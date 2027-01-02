//! What plugins show of a call, the mark that says one listens, and the sound
//! an `AudioPlayer` plays.

use std::path::PathBuf;
use std::sync::Arc;

use super::super::exits::folders;
use super::super::host::{Live, Shared};
use super::super::legacy::calls::{NOTICE, PLUGIN as NOTICE_OF};
use super::super::manifest::{Hears, Setting};
use super::super::types::UiKey;
use super::super::ui::Anchor;
use super::super::ui::draw::{Heard, Part};
use super::{Interaction, Spot, Used, bands, lock, offered, place};
use crate::app::App;
use crate::audio::State;
use crate::bidi::ResponseExt as _;
use crate::calls::CallUpdate;
use crate::model::{Action, Message};
use crate::plugins::text::fork_tr;
use crate::theme;

/// The host's words, whatever the plugin says of itself.
pub(super) const WARNING: &str = "Recording a call records other people's voices. Tell everyone on the call and ask for their consent first: in many places, Brazil's LGPD among them, keeping someone's voice or sending it to another company needs a lawful reason.";

pub(super) struct Notice {
    plugin: String,
    /// The switch that is turned on with it; none for a plugin that hears calls
    /// while it is on.
    key: Option<String>,
    /// The feature the plugin takes the place of listened to calls.
    adopted: bool,
}

/// Whether this switch is the one that has the plugin listen to calls.
pub(crate) fn listens(live: &Live, setting: &str) -> bool {
    live.manifest.hears_with() == Some(setting)
}

impl super::Plugins {
    /// Each time: the switch goes on once the user has read the words.
    pub(crate) fn ask_before_listening(&mut self, live: &Live, setting: &Setting) {
        self.notice = Some(Notice {
            plugin: live.id.clone(),
            key: Some(setting.key.clone()),
            adopted: false,
        });
    }

    /// The notice as an adoption leaves it owed.
    #[cfg(any(test, feature = "demo"))]
    pub(in crate::plugins) fn owe_notice_for_demo(&self, plugin: &str) {
        if let Some(host) = self.host() {
            host.save_for_demo(plugin, NOTICE, true);
        }
    }

    /// Before a plugin that hears calls while it is on hears the first.
    fn first_notice(&mut self) -> Option<Notice> {
        let host = Arc::clone(self.host().filter(|_| self.question.is_none())?);
        let mut all = host.all_live();
        all.retain(|live| {
            live.manifest.calls_audio == Some(Hears::WhileOn)
                && host.may_record(live) == Some(false)
        });
        let refused = &mut self.notice_refused;
        // It is on its way off.
        refused.take_if(|refused| all.iter().all(|live| live.id != *refused));
        let live = all.iter().find(|live| Some(&live.id) != refused.as_ref())?;
        Some(Notice {
            plugin: live.id.clone(),
            key: None,
            adopted: false,
        })
    }

    /// Who listened to calls as a part of Parlo does it again only after the
    /// same words.
    fn owed_notice(&self) -> Option<Notice> {
        let host = self.host().filter(|_| self.question.is_none())?;
        let live = host.live(NOTICE_OF)?;
        let owed = host.with_saved(&live, None, |saved| {
            saved(NOTICE).app == Some(&serde_json::Value::Bool(true))
        });
        let key = live.manifest.hears_with().filter(|_| owed)?.to_owned();
        Some(Notice {
            plugin: live.id.clone(),
            key: Some(key),
            adopted: true,
        })
    }
}

pub(super) fn notice(app: &mut App, ctx: &egui::Context) {
    if app.plugins.notice.is_none() {
        let owed = app.plugins.owed_notice();
        app.plugins.notice = owed.or_else(|| app.plugins.first_notice());
    }
    let Some(asked) = &app.plugins.notice else {
        return;
    };
    let adopted = asked.adopted;
    let live = app.plugins.host().and_then(|host| host.live(&asked.plugin));
    let Some(live) = live else {
        app.plugins.notice = None;
        return;
    };
    let (palette, locale) = (app.palette, app.locale);
    let name = app.plugin_name(&live.id, &live.name);
    let mut answer = None;
    let shown = egui::Modal::new(egui::Id::unique("plugin-listens"))
        .frame(
            egui::Frame::new()
                .fill(palette.overlay)
                .stroke(egui::Stroke::new(1.0, palette.outline))
                .corner_radius(egui::CornerRadius::same(theme::RADIUS + 4))
                .inner_margin(egui::Margin::same(22))
                .shadow(palette.modal_shadow()),
        )
        .backdrop_color(palette.shadow)
        .show(ctx, |ui| {
            let window = ui.ctx().content_rect();
            ui.set_width(440.0_f32.min((window.width() - 60.0).max(180.0)));
            let title = fork_tr(locale, "{plugin} will listen to your calls");
            let title = title.replace("{plugin}", &name);
            theme::paragraph(ui, title, theme::bold(18.0), palette.text);
            ui.add_space(10.0);
            let words = fork_tr(locale, WARNING);
            theme::paragraph(ui, words, theme::regular(13.5), palette.text);
            if adopted {
                ui.add_space(8.0);
                let words = fork_tr(locale, "It recorded calls before it became a plugin. Until you turn it on here or in its settings, it records none.");
                theme::paragraph(ui, words, theme::regular(13.5), palette.secondary);
            }
            ui.add_space(14.0);
            ui.horizontal_wrapped(|ui| {
                let on = fork_tr(locale, "Turn on");
                if theme::soft_button(ui, &palette, None, &on, true).clicked() {
                    answer = Some(true);
                }
                let cancel = crate::i18n::gettext(locale, "Cancel");
                if theme::soft_button(ui, &palette, None, &cancel, false).clicked() {
                    answer = Some(false);
                }
            });
        });
    if shown.should_close() {
        answer = answer.or(Some(false));
    }
    let Some(answer) = answer else {
        return;
    };
    let asked = app.plugins.notice.take();
    let (Some(Notice { plugin, key, .. }), Some(host)) = (asked, app.plugins.host().cloned())
    else {
        return;
    };
    let Some(key) = key else {
        if answer {
            host.allow_recording(&plugin);
        } else {
            app.plugins.notice_refused = Some(plugin.clone());
            host.files()
                .run(move |files| files.set_enabled(&plugin, false));
        }
        return;
    };
    // However it was asked, this was the answer.
    host.notice_read(&plugin);
    if answer {
        let (id, setting) = (plugin.clone(), key.clone());
        host.files()
            .run(move |files| files.set_setting(&id, &setting, true.into()));
        host.setting_changed(plugin, key, None, None);
    }
}

/// The player knows the parts of a sound by this and their number.
const PLAYS: &str = "parlo-sound:";

/// The sound a plugin's player plays: its files, one after the other.
pub(super) struct Playing {
    /// Which player it is of, see [`Heard`].
    id: String,
    parts: Vec<PathBuf>,
    at: usize,
    /// How long each part is, in seconds, once it was decoded.
    lengths: Vec<Option<f32>>,
    in_dialog: bool,
}

impl Playing {
    fn key(&self) -> String {
        format!("{PLAYS}{}:{}", self.at, self.id)
    }

    fn before(&self) -> f32 {
        self.lengths[..self.at].iter().flatten().sum()
    }

    fn total(&self) -> Option<f32> {
        self.lengths.iter().copied().sum()
    }
}

impl App {
    /// The user used a player: with `to` it goes on from that second, without
    /// it stops or starts.
    pub(super) fn use_sound(&mut self, shared: &Arc<Shared>, used: Interaction) {
        let Interaction {
            plugin,
            anchor,
            action: Used::Sound { id, parts, to },
            ..
        } = used
        else {
            return;
        };
        let same = self
            .plugins
            .sound
            .as_ref()
            .is_some_and(|sound| sound.id == id);
        if !same {
            let Some(parts) = self.parts(shared, &plugin, &parts) else {
                self.toast_error(fork_tr(self.locale, "The recording is no longer here."));
                return;
            };
            self.stop_sound();
            self.plugins.sound = Some(Playing {
                id,
                lengths: vec![None; parts.len()],
                parts,
                at: 0,
                in_dialog: anchor == Anchor::Dialog,
            });
        }
        let Some(sound) = &mut self.plugins.sound else {
            return;
        };
        match to {
            Some(to) => {
                // Only among the parts whose length is known.
                let mut left = to.max(0.0);
                let mut at = 0;
                while let Some(Some(length)) = sound.lengths.get(at)
                    && left > *length
                    && at + 1 < sound.parts.len()
                {
                    left -= length;
                    at += 1;
                }
                sound.at = at;
                let fraction = sound.lengths[at].map_or(0.0, |length| left / length.max(0.1));
                self.play_part(Some(fraction.clamp(0.0, 1.0)));
            }
            None => self.play_part(None),
        }
    }

    fn parts(&self, shared: &Shared, plugin: &str, parts: &[Part]) -> Option<Vec<PathBuf>> {
        let live = shared.live(plugin)?;
        let (roots, fence) = shared.folders_of(&live);
        let found = parts.iter().map(|part| match part {
            Part::File(path) => path.is_file().then(|| path.clone()),
            Part::InFolder { root, path } => {
                let root = roots.iter().find(|known| known.id == *root)?;
                let place = folders::place(root, path, &fence).ok()?;
                folders::open(&place).ok()?;
                Some(place.real)
            }
        });
        found
            .collect::<Option<Vec<_>>>()
            .filter(|parts| !parts.is_empty())
    }

    /// Plays or stops the part that is on; with `from`, plays it from there.
    fn play_part(&mut self, from: Option<f32>) {
        let Some(sound) = &mut self.plugins.sound else {
            return;
        };
        let (key, path) = (sound.key(), sound.parts[sound.at].clone());
        self.silence_the_rest();
        let done = match from {
            Some(from) => self.player.seek(&key, &path, from),
            None => self.player.toggle(&key, &path),
        };
        if let Err(error) = done {
            self.plugins.sound = None;
            self.toast_error(error);
        }
    }

    fn stop_sound(&mut self) {
        if let Some(sound) = self.plugins.sound.take()
            && self.player.holds(&sound.key())
        {
            self.player.stop();
        }
    }

    /// Has the bands know how the sound stands, once a frame.
    pub(super) fn follow_sound(&mut self) {
        let Some(sound) = &mut self.plugins.sound else {
            return;
        };
        let status = self.player.status(&sound.key());
        if !status.total.is_zero() {
            sound.lengths[sound.at] = Some(status.total.as_secs_f32());
        }
        let heard = Heard {
            playing: matches!(status.state, State::Playing | State::Loading),
            at: sound.before() + status.position.as_secs_f32(),
            total: sound.total(),
        };
        let known = (sound.id.clone(), heard);
        let in_dialog = sound.in_dialog;
        let host = self.plugins.host();
        let gone = in_dialog && host.is_none_or(|shared| shared.dialog().is_none());
        // Something else plays now.
        let over = status.state == State::Idle && self.player.current().is_some();
        if gone || over {
            self.stop_sound();
        }
        if let Some(desk) = &self.plugins.desk {
            *lock(&desk.sound) = (!gone && !over).then_some(known);
        }
    }
}

/// A clip came to its end. Whether it was a plugin's, whose next part follows.
pub(crate) fn sound_ended(app: &mut App, finished: &str) -> bool {
    if !finished.starts_with(PLAYS) {
        return false;
    }
    if let Some(sound) = &mut app.plugins.sound
        && sound.key() == finished
    {
        sound.at += 1;
        if sound.at < sound.parts.len() {
            app.play_part(None);
        } else {
            app.plugins.sound = None;
            if let Some(desk) = &app.plugins.desk {
                *lock(&desk.sound) = None;
            }
        }
    }
    true
}

/// How a player's sound stands, if it is the one that is on.
pub(super) fn heard(desk: &super::Desk, id: &str) -> Heard {
    let sound = lock(&desk.sound);
    match &*sound {
        Some((known, heard)) if known == id => *heard,
        _ => Heard::default(),
    }
}

/// The plugins that listen to this call now, by name.
fn listeners(app: &App, call: &CallUpdate) -> Vec<String> {
    let Some(shared) = app.plugins.host() else {
        return Vec::new();
    };
    let plugins = shared.audio.listeners(call.generation);
    plugins
        .iter()
        .map(|plugin| app.plugin_name(plugin, plugin))
        .collect()
}

/// The mark in the strip of a call, while a plugin listens.
pub(crate) fn listening_mark(app: &App, ui: &mut egui::Ui, call: &CallUpdate) {
    let names = listeners(app, call);
    if names.is_empty() {
        return;
    }
    let mark = format!("● {}", fork_tr(app.locale, "Recording"));
    let response = theme::text(ui, mark, theme::semibold(12.5), app.palette.on_accent);
    response.bidi_hover_text(names.join(", "));
}

/// On the screen of a call: who listens, and the plugins' own bands.
pub(crate) fn on_a_call(app: &mut App, ui: &mut egui::Ui, call: &CallUpdate, area: egui::Rect) {
    let Some(offer) = offered(ui.ctx()) else {
        return;
    };
    let key = lock(&offer.desk.call)
        .as_ref()
        .filter(|(generation, _)| *generation == call.generation)
        .map(|(_, call)| UiKey::Call(call.clone()));
    let names = listeners(app, call);
    let draws = key.is_some() && offer.keeper().draws_at(Anchor::CallBand);
    if names.is_empty() && !draws {
        return;
    }
    let width = 420.0_f32.min(area.width());
    let left = area.center().x - width / 2.0;
    let rect = egui::Rect::from_min_size(
        egui::pos2(left, area.top() + 44.0),
        egui::vec2(width, (area.height() - 44.0).max(0.0) / 2.0),
    );
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
        ui.vertical_centered(|ui| {
            if !names.is_empty() {
                let text = fork_tr(app.locale, "{plugin} is listening to this call");
                let text = text.replace("{plugin}", &names.join(", "));
                let (font, color) = (theme::medium(13.0), app.palette.danger);
                theme::paragraph(ui, format!("● {text}"), font, color);
            }
            let Some(key) = key else {
                return;
            };
            let UiKey::Call(of) = &key else {
                return;
            };
            let chat = app.chat(&of.chat).cloned();
            let natural = |response| response;
            let spot = Spot {
                anchor: Anchor::CallBand,
                key: &key,
                chat: chat.as_ref(),
                only: None,
                stop: &natural,
            };
            place(app, ui, &spot);
        });
    });
}

/// The bands of the calls a row of the Calls page stands for.
pub(crate) fn of_history(app: &App, ui: &mut egui::Ui, row: &[Message], actions: &mut Vec<Action>) {
    let Some(chat) = row.first().and_then(|message| app.chat(&message.chat)) else {
        return;
    };
    let (palette, locale) = (app.palette, app.locale);
    let width = ui.available_width() - 76.0;
    if width < 40.0 {
        return;
    }
    egui::Frame::new()
        .inner_margin(egui::Margin {
            left: 70,
            ..egui::Margin::ZERO
        })
        .show(ui, |ui| {
            for message in row {
                bands(
                    ui,
                    chat,
                    message,
                    &palette,
                    locale,
                    None,
                    Vec::new,
                    &|_, _, _, _| {},
                    width,
                    actions,
                );
            }
        });
}

/// Lets the user pick where a copy of a file goes. On a thread of its own: the
/// system's dialog blocks the one that opens it.
pub(super) fn save_as(
    locale: crate::i18n::Locale,
    from: PathBuf,
    name: String,
    reply: tokio::sync::oneshot::Sender<Result<bool, super::types::Error>>,
) {
    let saving = std::thread::Builder::new()
        .name("parlo-plugin-save".into())
        .spawn(move || {
            let mut dialog = rfd::FileDialog::new()
                .set_title(crate::i18n::gettext(locale, "Save attachment"))
                .set_file_name(&name);
            // Windows adds the extension to a name typed without one.
            if let Some(extension) = std::path::Path::new(&name)
                .extension()
                .and_then(|end| end.to_str())
                .filter(|_| cfg!(windows))
            {
                dialog = dialog.add_filter(extension.to_uppercase(), &[extension]);
            }
            let answer = match dialog.save_file() {
                None => Ok(false),
                Some(to) if to == from => Ok(true),
                Some(to) => std::fs::copy(&from, &to).map(|_| true).map_err(|error| {
                    super::types::Error::new(
                        super::types::code::FAILED,
                        format!("the copy could not be written: {:?}", error.kind()),
                    )
                }),
            };
            let _ = reply.send(answer);
        });
    if let Err(error) = saving {
        log::warn!("no thread for saving a copy: {error}");
    }
}

/// Opens a file outside, or shows it in its folder. Both can take a while.
pub(super) fn open_outside(locale: crate::i18n::Locale, path: PathBuf, harmless: bool) {
    std::thread::spawn(move || {
        if harmless {
            if crate::opener::open_or_reveal(locale, &path).is_err() {
                log::warn!("a file of a plugin's folder could not be opened");
            }
        } else if crate::opener::show_in_folder(&path).is_err() {
            log::warn!("a file of a plugin's folder could not be shown");
        }
    });
}
