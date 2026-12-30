//! The settings a plugin declares: the app's on the plugin's row in Settings >
//! Plugins, and a chat's own in its info panel.

use std::borrow::Cow;
use std::sync::Arc;

use serde_json::Value;

use crate::app::App;
use crate::backend::Command;
use crate::fork_text::FieldExt;
use crate::i18n::Locale;
use crate::llm_providers::keys::{self, Status};
use crate::llm_providers::{self as providers, Provider};
use crate::model::{Action, Chat, Page};
use crate::plugins::authorize::{Place, Thing};
use crate::plugins::condition::{self, At};
use crate::plugins::host::gate::Op;
use crate::plugins::host::{Live, Shared, shown};
use crate::plugins::manifest::{Setting, SettingScope, SettingType};
use crate::plugins::text::fork_tr;
use crate::plugins::types::ChatRef;
use crate::theme::{self, Palette};
use crate::ui::focus::{Stop, TabStop as _};

use super::super::theme_option;
use super::{widgets, wrapped};

/// The longest text a setting takes, in characters.
const MAX_TEXT: usize = 1_000;

/// A setting as it stands where it is drawn.
struct Standing {
    value: Option<Value>,
    enabled: bool,
    /// The app's switch decides for every chat.
    overridden: bool,
}

fn standing(
    host: &Shared,
    live: &Live,
    setting: &Setting,
    at: At,
    chat: Option<&ChatRef>,
) -> Standing {
    host.with_saved(live, chat, |saved| {
        let stored = saved(&setting.key);
        Standing {
            value: condition::effective(setting, stored).cloned(),
            enabled: condition::is_enabled(&live.manifest.settings, setting, at, saved),
            overridden: at != At::App && condition::overridden(setting, stored.app),
        }
    })
}

/// The name of the setting `setting` waits for.
fn waits_for<'a>(live: &'a Live, setting: &Setting, locale: Locale) -> Option<&'a str> {
    let key = &setting.enabled_when.as_ref()?.key;
    let other = live
        .manifest
        .settings
        .iter()
        .find(|other| other.key == *key)?;
    Some(live.words(locale, &other.label))
}

/// The app's settings of a plugin that is on.
pub(super) fn of_app(ui: &mut egui::Ui, app: &mut App, host: &Arc<Shared>, live: &Live) {
    let palette = app.palette;
    let locale = app.locale;
    for setting in &live.manifest.settings {
        if setting.hidden || !condition::is_shown(setting, At::App) {
            continue;
        }
        let standing = standing(host, live, setting, At::App, None);
        let mut description = setting
            .description
            .as_deref()
            .map_or("", |text| live.words(locale, text))
            .to_owned();
        if !standing.enabled
            && let Some(other) = waits_for(live, setting, locale)
        {
            add(&mut description, &needs(locale, other));
        }
        let provider = provider(app, setting, standing.value.as_ref());
        if let Some(problem) = provider.problem(app) {
            add(&mut description, &problem);
        }
        let label = live.words(locale, &setting.label);
        let id = egui::Id::unique("plugin-setting").with((&live.id, &setting.key));
        let mut changed = None;
        widgets::setting_row(ui, &palette, label, &description, |ui| {
            ui.add_enabled_ui(standing.enabled, |ui| {
                changed = control(
                    ui, app, id, live, setting, label, &standing, &provider, None,
                );
            });
        });
        if let Some(value) = changed {
            app.plugins.setting_edited(id, setting, live, None);
            let (plugin, key) = (live.id.clone(), setting.key.clone());
            host.files()
                .run(move |files| files.set_setting(&plugin, &key, value));
        }
    }
}

/// Where the first of these controls stands in the info panel's Tab order,
/// before Leave.
const FIRST_STOP: u8 = 21;
/// The last one before Leave; the rest come after all others.
const LAST_STOP: u8 = 29;
const AFTER_ALL: u8 = 100;

fn stop(number: u8) -> Stop {
    let stop = FIRST_STOP.saturating_add(number);
    Stop::InfoControl(if stop <= LAST_STOP {
        stop
    } else {
        AFTER_ALL.saturating_add(number)
    })
}

/// What plugins let be set for one chat, in its info panel.
pub(crate) fn of_chat(app: &mut App, ui: &mut egui::Ui, chat: &str) {
    let Some(host) = app.plugins.host().cloned() else {
        return;
    };
    let Some(chat) = app.chat(chat).cloned() else {
        return;
    };
    let mut stops = 0;
    for live in host.all_live() {
        let account = app.account().id.0.clone();
        let place = Place::Chat {
            account: &account,
            chat: &chat.id,
            locked: chat.locked,
        };
        if host.allow(&live, Thing::Own, place).is_ok() {
            settings_of_chat(app, ui, &host, &live, account, &chat, &mut stops);
        }
    }
}

fn settings_of_chat(
    app: &mut App,
    ui: &mut egui::Ui,
    host: &Arc<Shared>,
    live: &Live,
    account: String,
    chat: &Chat,
    stops: &mut u8,
) {
    let palette = app.palette;
    let locale = app.locale;
    let at = At::Chat(Some(shown::chat(chat).kind));
    let key = ChatRef {
        account,
        chat: chat.id.clone(),
    };
    for setting in &live.manifest.settings {
        if setting.hidden || setting.scope == SettingScope::App || !condition::is_shown(setting, at)
        {
            continue;
        }
        let standing = standing(host, live, setting, at, Some(&key));
        let provider = provider(app, setting, standing.value.as_ref());
        let label = live.words(locale, &setting.label);
        ui.add_space(8.0);
        wrapped(ui, label, theme::medium(14.0), palette.text);
        // The plugin's own words here are about the app's switch.
        let note = if standing.overridden {
            Some(
                fork_tr(
                    locale,
                    "On for every chat in Settings > Plugins, by {plugin}.",
                )
                .replace("{plugin}", live.words(locale, &live.name)),
            )
        } else if !standing.enabled {
            waits_for(live, setting, locale).map(|other| needs(locale, other))
        } else {
            provider.problem(app)
        };
        let decided_elsewhere = standing.overridden || !standing.enabled;
        let note = note.unwrap_or_else(|| {
            fork_tr(locale, "Only for this chat, by {plugin}.")
                .replace("{plugin}", live.words(locale, &live.name))
        });
        wrapped(ui, &note, theme::regular(12.5), palette.secondary);
        ui.add_space(4.0);
        let id = egui::Id::unique("plugin-chat-setting").with((&live.id, &setting.key, &key.chat));
        let mut changed = None;
        ui.horizontal(|ui| {
            ui.add_enabled_ui(!decided_elsewhere, |ui| {
                let stop = stop(*stops);
                changed = control(
                    ui,
                    app,
                    id,
                    live,
                    setting,
                    label,
                    &standing,
                    &provider,
                    Some(stop),
                );
            });
            *stops = stops.saturating_add(1);
            if decided_elsewhere {
                let open = fork_tr(locale, "Open Settings > Plugins");
                let response = theme::link(ui, open, theme::regular(12.5), palette.accent)
                    .tab_stop(stop(*stops));
                *stops = stops.saturating_add(1);
                if response.clicked() {
                    open_page(app);
                }
            }
        });
        if let Some(value) = changed {
            app.plugins
                .setting_edited(id, setting, live, Some(key.clone()));
            app.account()
                .backend
                .send(Command::Plugin(Box::new(Op::SetSetting {
                    plugin: live.id.clone(),
                    key: setting.key.clone(),
                    chat: key.chat.clone(),
                    value,
                    reply: None,
                })));
        }
    }
}

/// Goes to Settings > Plugins.
pub(crate) fn open_page(app: &mut App) {
    let title = fork_tr(app.locale, "Plugins").into_owned();
    app.actions.push(Action::Open(Page::Settings));
    app.actions.push(Action::SearchSettings(title));
}

fn needs(locale: Locale, other: &str) -> String {
    fork_tr(locale, "First set “{setting}”.").replace("{setting}", other)
}

fn add(description: &mut String, sentence: &str) {
    if !description.is_empty() {
        description.push(' ');
    }
    description.push_str(sentence);
}

/// What a `provider` setting stands on.
enum Picked {
    /// It is another type of setting.
    NoProvider,
    /// None is picked.
    Nothing,
    /// It is no longer in Settings > Providers.
    Removed,
    Found(Provider),
}

fn provider(app: &App, setting: &Setting, value: Option<&Value>) -> Picked {
    if setting.kind != SettingType::Provider {
        return Picked::NoProvider;
    }
    match value.and_then(Value::as_str) {
        None => Picked::Nothing,
        Some(id) => providers::list(&app.settings)
            .iter()
            .find(|provider| provider.id.as_str() == id)
            .map_or(Picked::Removed, |provider| Picked::Found(provider.clone())),
    }
}

impl Picked {
    /// Why it cannot be used, as far as the window knows without the keyring.
    fn problem(&self, app: &App) -> Option<String> {
        let locale = app.locale;
        let problem = match self {
            Self::NoProvider => return None,
            Self::Nothing | Self::Removed if providers::list(&app.settings).is_empty() => {
                return Some(
                    fork_tr(
                        locale,
                        "There is no provider yet: add one in Settings > Providers.",
                    )
                    .into_owned(),
                );
            }
            Self::Nothing => return None,
            Self::Removed => providers::UNKNOWN,
            Self::Found(provider) => match keys::status(&provider.id)? {
                Status::Absent if provider.kind.needs_key() => providers::NO_KEY,
                Status::Saved { origin } if origin != provider.origin() => providers::KEY_ELSEWHERE,
                Status::Failed(error) => error,
                _ => return None,
            },
        };
        Some(providers::i18n::error_text(locale, problem))
    }
}

/// The host's control for a setting; the value the user gave it, if any.
#[expect(clippy::too_many_arguments, reason = "each is one fact of the row")]
fn control(
    ui: &mut egui::Ui,
    app: &mut App,
    id: egui::Id,
    live: &Live,
    setting: &Setting,
    label: &str,
    standing: &Standing,
    provider: &Picked,
    stop: Option<Stop>,
) -> Option<Value> {
    let stopped = |response: egui::Response| match stop {
        Some(stop) => response.tab_stop(stop),
        None => response,
    };
    let text = standing
        .value
        .as_ref()
        .and_then(Value::as_str)
        .unwrap_or("");
    match setting.kind {
        SettingType::Bool => {
            let set = standing.value.as_ref().and_then(Value::as_bool) == Some(true);
            // One that waits for another counts as off.
            let mut on = set && (standing.enabled || standing.overridden);
            let response = stopped(widgets::switch(ui, &mut on));
            theme::reveal_focus(&response);
            response.widget_info(|| {
                egui::WidgetInfo::selected(egui::Role::CheckBox, ui.is_enabled(), on, label)
            });
            response.changed().then(|| on.into())
        }
        SettingType::String => {
            let palette = app.palette;
            let draft_id = id.with("draft");
            // What is saved comes back a frame later, so what is typed is kept
            // here meanwhile.
            let mut draft = ui
                .data(|data| data.get_temp::<String>(draft_id))
                .unwrap_or_else(|| text.to_owned());
            let hint = match &setting.placeholder {
                Some(placeholder) => live.words(app.locale, placeholder).to_owned(),
                None => setting.default.as_str().unwrap_or_default().to_owned(),
            };
            let response = stopped(
                ui.add(
                    egui::TextEdit::singleline(&mut draft)
                        .id(id)
                        .fork_hint(ui, hint)
                        .font(theme::regular(13.0))
                        .text_color(palette.text)
                        .char_limit(MAX_TEXT)
                        .desired_width(220.0_f32.min(ui.available_width())),
                ),
            );
            response.widget_info(|| {
                let mut info =
                    egui::WidgetInfo::text_edit(ui.is_enabled(), text, draft.as_str(), "");
                info.label = Some(label.to_owned());
                info
            });
            let changed = response.changed();
            let value = changed.then(|| draft.clone().into());
            // Asked first: egui answers it under the lock `data_mut` holds.
            let keep = changed || response.has_focus();
            ui.data_mut(|data| {
                if keep {
                    data.insert_temp(draft_id, draft);
                } else {
                    data.remove::<String>(draft_id);
                }
            });
            value
        }
        SettingType::Provider => {
            let empty = setting.placeholder.as_deref();
            let empty = empty.map(|text| live.words(app.locale, text));
            picker(ui, app, id, label, empty, provider, &stopped)
        }
        SettingType::Enum => choices(ui, app, id, live, setting, label, text, &stopped),
        SettingType::Integer => {
            let value = standing.value.as_ref().and_then(Value::as_i64)?;
            slider(ui, app, id, setting, label, value, &stopped)
        }
    }
}

/// Picking a provider here is what lets the plugin use it.
fn picker(
    ui: &mut egui::Ui,
    app: &mut App,
    id: egui::Id,
    label: &str,
    empty: Option<&str>,
    picked: &Picked,
    stopped: &dyn Fn(egui::Response) -> egui::Response,
) -> Option<Value> {
    let palette: Palette = app.palette;
    let locale = app.locale;
    let list = providers::list(&app.settings);
    if list.is_empty() {
        let open = fork_tr(locale, "Open Providers");
        if stopped(theme::soft_button(ui, &palette, None, &open, false)).clicked() {
            let search = providers::i18n::gettext(locale, "Providers").into_owned();
            app.actions.push(Action::Open(Page::Settings));
            app.actions.push(Action::SearchSettings(search));
        }
        return None;
    }
    let current = match picked {
        Picked::Found(provider) => {
            let ctx = ui.ctx().clone();
            keys::check_in_background(&provider.id, move || ctx.request_repaint());
            Some(provider)
        }
        _ => None,
    };
    let shown: Cow<'_, str> = match (current, picked) {
        (Some(provider), _) => provider.name.as_str().into(),
        (None, Picked::Removed) => fork_tr(locale, "Removed provider"),
        (None, _) => empty.map_or_else(|| fork_tr(locale, "Not set"), Cow::Borrowed),
    };
    let mut chosen = None;
    let response = egui::ComboBox::from_id_salt(id)
        .selected_text(shown.as_ref())
        .width(220.0_f32.min(ui.available_width()))
        .show_ui(ui, |ui| {
            let none = matches!(picked, Picked::Nothing);
            let nothing = empty.map_or_else(|| fork_tr(locale, "Not set"), Cow::Borrowed);
            if theme_option(ui, &palette, &nothing, none) && !none {
                chosen = Some(Value::from(""));
            }
            for provider in list {
                let same = current.is_some_and(|current| current.id == provider.id);
                if theme_option(ui, &palette, &provider.name, same) && !same {
                    chosen = Some(provider.id.as_str().into());
                }
            }
        })
        .response;
    stopped(response).widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::ComboBox,
            ui.is_enabled(),
            format!("{label}: {shown}"),
        )
    });
    chosen
}

#[expect(clippy::too_many_arguments, reason = "each is one fact of the row")]
fn choices(
    ui: &mut egui::Ui,
    app: &App,
    id: egui::Id,
    live: &Live,
    setting: &Setting,
    label: &str,
    value: &str,
    stopped: &dyn Fn(egui::Response) -> egui::Response,
) -> Option<Value> {
    let current = setting.choices.iter().find(|choice| choice.value == value);
    let shown = current.map_or("", |choice| live.words(app.locale, &choice.label));
    let mut chosen = None;
    let response = egui::ComboBox::from_id_salt(id)
        .selected_text(shown)
        .width(220.0_f32.min(ui.available_width()))
        .show_ui(ui, |ui| {
            for choice in &setting.choices {
                let same = choice.value == value;
                let text = live.words(app.locale, &choice.label);
                if theme_option(ui, &app.palette, text, same) && !same {
                    chosen = Some(choice.value.as_str().into());
                }
            }
        })
        .response;
    stopped(response).widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::ComboBox,
            ui.is_enabled(),
            format!("{label}: {shown}"),
        )
    });
    chosen
}

fn slider(
    ui: &mut egui::Ui,
    app: &App,
    id: egui::Id,
    setting: &Setting,
    label: &str,
    value: i64,
    stopped: &dyn Fn(egui::Response) -> egui::Response,
) -> Option<Value> {
    let range = setting.range.as_ref()?;
    // What is saved comes back a frame later, so where it is dragged to is
    // kept here meanwhile.
    let draft_id = id.with("draft");
    let mut draft = ui
        .data(|data| data.get_temp::<i64>(draft_id))
        .unwrap_or(value);
    let unit = range.unit.as_deref().unwrap_or_default();
    theme::text(
        ui,
        format!("{draft}{unit}"),
        theme::regular(13.0),
        app.palette.text,
    );
    let slider = egui::Slider::new(&mut draft, range.min..=range.max).show_value(false);
    let response = stopped(ui.add(slider));
    theme::reveal_focus(&response);
    response.widget_info(|| egui::WidgetInfo::slider(ui.is_enabled(), draft as f64, label));
    let changed = response.changed();
    let keep = changed || response.dragged() || response.has_focus();
    ui.data_mut(|data| {
        // The host asks whether this is still being changed by its own id.
        data.insert_temp(id.with("control"), response.id);
        if keep {
            data.insert_temp(draft_id, draft);
        } else {
            data.remove::<i64>(draft_id);
        }
    });
    changed.then(|| draft.into())
}
