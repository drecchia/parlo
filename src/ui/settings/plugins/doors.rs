//! Where other programs reach a plugin, on its page: the switch, the address,
//! the port and the token of each listener, what is typed for its command, and
//! the switch that takes the pace off the HTTP API's sends. All of it is the
//! user's: nothing here can be changed by a plugin.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};

use crate::app::App;
use crate::backend::Command;
use crate::fork_text::FieldExt as _;
use crate::i18n::Locale;
use crate::plugins::doors::{Closed, Config, Fault, State};
use crate::plugins::host::gate::Op;
use crate::plugins::host::gate::pace::{self, Answer, HTTP_API, Sheet, What};
use crate::plugins::host::{Live, Shared};
use crate::plugins::manifest::doors::Listener;
#[cfg(any(test, feature = "demo"))]
use crate::plugins::pacing::Stopped;
use crate::plugins::pacing::{self, ApiAccount, Saved, Stop};
use crate::plugins::text::fork_tr;
use crate::theme::{self, Icon};

use super::pace::{number, words};
use super::{widgets, wrapped};

/// The lowest port: those below need special rights.
const MIN_PORT: u16 = 1024;
/// How long the pace on screen may differ from what is in force.
const FRESH: f64 = 5.0;

#[derive(Default)]
struct View {
    /// What is typed and not saved, by the plugin, the listener and the field.
    drafts: BTreeMap<(String, String, &'static str), String>,
    /// An address other computers reach, until the user said they mean it.
    opening: Option<(String, String, IpAddr)>,
    pace: Pace,
}

/// The pace of the HTTP API, by account.
#[derive(Default)]
struct Pace {
    /// None for one that could not be read.
    sheets: BTreeMap<String, Option<Sheet>>,
    waiting: Vec<(String, Receiver<Answer>)>,
    asked: f64,
    asking: bool,
    /// What it waits for is a save.
    saving: bool,
    failed: bool,
}

thread_local! {
    static VIEW: RefCell<View> = RefCell::new(View::default());
}

/// The pace of every account as it is without a worker; `asking` whether the
/// user is about to switch it off for the HTTP API, `stop` why nothing leaves
/// the first of them, and `opens` the listener they are about to open to the
/// network.
#[cfg(any(test, feature = "demo"))]
pub(crate) fn asks_for_demo(
    app: &App,
    asking: bool,
    stop: Option<Stop>,
    opens: Option<(String, String)>,
) {
    let mut stop = stop;
    let mut sheet = || {
        let stop = stop.take();
        let mut sheet = Sheet {
            settings: Default::default(),
            caps: Default::default(),
            stopped: (stop == Some(Stop::Refused)).then(|| Stopped {
                at: 0,
                back: Default::default(),
            }),
        };
        sheet.caps.paused = stop == Some(Stop::User);
        sheet
    };
    VIEW.with_borrow_mut(|view| {
        view.opening =
            opens.map(|(plugin, listener)| (plugin, listener, IpAddr::from([0, 0, 0, 0])));
        view.pace.asking = asking;
        view.pace.asked = f64::MAX;
        let ids = app.accounts.iter().map(|account| account.id.as_str());
        view.pace.sheets = ids.map(|id| (id.to_owned(), Some(sheet()))).collect();
    });
}

pub(super) fn of_plugin(ui: &mut egui::Ui, app: &mut App, host: &Arc<Shared>, live: &Live) {
    if live.manifest.listeners.is_empty() && live.manifest.cli.is_empty() {
        return;
    }
    VIEW.with_borrow_mut(|view| {
        for listener in &live.manifest.listeners {
            ui.push_id(&listener.id, |ui| {
                self::listener(ui, app, host, live, listener, view)
            });
        }
        if live.id == HTTP_API {
            api_pace(ui, app, &mut view.pace);
        }
    });
    let (locale, palette) = (app.locale, app.palette);
    for entry in &live.manifest.cli {
        let line = fork_tr(
            locale,
            "On the command line, while Parlo is closed: {command}",
        );
        let line = line.replace("{command}", &format!("parlo {}", entry.command));
        wrapped(ui, &line, theme::regular(12.5), palette.secondary);
        ui.add_space(6.0);
    }
    let mut rules = host.door_rules(&live.id);
    let label = fork_tr(locale, "Also while an app lock is set");
    let about = fork_tr(
        locale,
        "Without this, other programs get no answer as long as Parlo has an app lock, open or not.",
    );
    widgets::setting_row(ui, &palette, &label, &about, |ui| {
        if switch(ui, &mut rules.despite_lock, &label) {
            host.set_door_rules(&live.id, rules);
        }
    });
}

fn switch(ui: &mut egui::Ui, on: &mut bool, label: &str) -> bool {
    let response = widgets::switch(ui, on);
    theme::reveal_focus(&response);
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::CheckBox, ui.is_enabled(), *on, label)
    });
    response.changed()
}

fn state_line(locale: Locale, state: &State, at: SocketAddr) -> (String, bool) {
    let filled = |text: &'static str, address: SocketAddr| {
        fork_tr(locale, text).replace("{address}", &address.to_string())
    };
    match state {
        State::Starting => (fork_tr(locale, "Starting…").into_owned(), false),
        State::Closed(Closed::AsBefore) => {
            (filled("The address {address} is closed, as before.", at), false)
        }
        State::Closed(Closed::Damaged) => (
            fork_tr(
                locale,
                "What was saved of its address is damaged, so it is closed. Open makes it anew.",
            )
            .into_owned(),
            true,
        ),
        State::Closed(Closed::NotTakenOver) => (
            fork_tr(
                locale,
                "Its settings from before are not taken over yet, so its address is closed.",
            )
            .into_owned(),
            true,
        ),
        State::Closed(Closed::Unread) => (
            fork_tr(
                locale,
                "The settings of its address could not be read, so it is closed.",
            )
            .into_owned(),
            true,
        ),
        State::Listening(at) => (filled("Listening on {address}", *at), false),
        State::Failed(Fault::Taken) => (
            filled(
                "Could not start: another program uses {address}. Pick another port.",
                at,
            ),
            true,
        ),
        State::Failed(Fault::Address) => (
            filled(
                "Could not start: this computer does not let Parlo listen on {address}.",
                at,
            ),
            true,
        ),
        State::Failed(Fault::Keyring) => (
            fork_tr(
                locale,
                "Could not start: the system's keyring gave no token. Unlock it, then turn the plugin off and on.",
            )
            .into_owned(),
            true,
        ),
    }
}

/// Where clients of this computer reach it, or of others.
fn reached(at: SocketAddr) -> SocketAddr {
    let ip = match at.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => std::net::Ipv4Addr::LOCALHOST.into(),
        IpAddr::V6(ip) if ip.is_unspecified() => std::net::Ipv6Addr::LOCALHOST.into(),
        ip => ip,
    };
    SocketAddr::new(ip, at.port())
}

fn listener(
    ui: &mut egui::Ui,
    app: &mut App,
    host: &Arc<Shared>,
    live: &Live,
    listener: &Listener,
    view: &mut View,
) {
    let (locale, palette) = (app.locale, app.palette);
    let (config, state, at) = stands(host, live, listener);
    let small = || theme::regular(12.5);
    let mut next = config.clone();

    let name = listener.label.as_deref().unwrap_or(&live.name);
    let label = live.words(locale, name).to_owned();
    let (line, bad) = state_line(locale, &state, at);
    widgets::setting_row(ui, &palette, &label, "", |_| {});
    let color = if bad {
        palette.danger
    } else {
        palette.secondary
    };
    wrapped(ui, &line, small(), color);
    if is_shut(&state) {
        open_button(ui, app, host, live, listener, at);
    }
    if host.door_config(&live.id, &listener.id).is_err() {
        // What is typed now would take the place of what nobody has seen.
        ui.add_space(8.0);
        return;
    }
    ui.add_space(6.0);

    // The address.
    let key = |field| (live.id.clone(), listener.id.clone(), field);
    let title = fork_tr(locale, "Address");
    let about = match config.address.is_loopback() {
        true => {
            "127.0.0.1 keeps it on this computer. Another address, such as 0.0.0.0, opens it to your network."
        }
        false => {
            "Open to your network over plain HTTP: anyone who can watch it can read the token and what is sent. The token is always needed here. Use 127.0.0.1 unless you need this."
        }
    };
    let typed = field(
        ui,
        app,
        &title,
        about,
        140.0,
        &config.address.to_string(),
        view,
        key("address"),
    );
    if let Some(typed) = typed {
        match typed.parse::<IpAddr>() {
            Ok(ip) if ip.is_loopback() || ip == config.address => next.address = ip,
            Ok(ip) => view.opening = Some((live.id.clone(), listener.id.clone(), ip)),
            Err(_) => app.toast_error(fork_tr(
                locale,
                "The address must be an IP address, such as 127.0.0.1 or 0.0.0.0.",
            )),
        }
    }
    if let Some((plugin, of, ip)) = &view.opening
        && *plugin == live.id
        && *of == listener.id
    {
        let ip = *ip;
        let ask = fork_tr(
            locale,
            "On {address} other computers can reach it, without encryption: whoever watches your network can read the token and what is sent. Open it all the same?",
        );
        let ask = ask.replace("{address}", &ip.to_string());
        wrapped(ui, &ask, small(), palette.danger);
        let mut done = false;
        ui.horizontal(|ui| {
            let open = fork_tr(locale, "Open it to the network");
            if theme::soft_button(ui, &palette, None, &open, false).clicked() {
                next.address = ip;
                next.on = true;
                done = true;
            }
            let cancel = fork_tr(locale, "Cancel");
            done |= theme::soft_button(ui, &palette, None, &cancel, false).clicked();
        });
        if done {
            view.opening = None;
        }
    }

    // The port.
    let title = fork_tr(locale, "Port");
    let about = "A number from 1024 to 65535. It moves there at once.";
    let typed = field(
        ui,
        app,
        &title,
        about,
        80.0,
        &at.port().to_string(),
        view,
        key("port"),
    );
    if let Some(typed) = typed {
        match typed.parse::<u16>() {
            Ok(port) if port >= MIN_PORT => {
                next.port = Some(port).filter(|port| *port != listener.port);
            }
            _ => app.toast_error(fork_tr(
                locale,
                "The port must be a number from 1024 to 65535.",
            )),
        }
    }

    // Who gets in.
    if listener.waivable && config.address.is_loopback() {
        let label = fork_tr(locale, "Token needed");
        let about = fork_tr(
            locale,
            "Without it, every program on this computer can ask. On an address other computers reach it is always needed.",
        );
        let mut needed = !config.without_token;
        widgets::setting_row(ui, &palette, &label, &about, |ui| {
            if switch(ui, &mut needed, &label) {
                next.without_token = !needed;
            }
        });
    }
    if let State::Listening(at) = state {
        reach(
            ui,
            app,
            host,
            live,
            listener,
            reached(at),
            config.is_waived(listener),
        );
    }
    if next != config {
        host.set_door(&live.id, &listener.id, next);
    }
    ui.add_space(8.0);
}

/// One line that is typed, and saved when it is left. Answers what was typed.
#[expect(clippy::too_many_arguments, reason = "each is one fact of the row")]
fn field(
    ui: &mut egui::Ui,
    app: &App,
    label: &str,
    about: &'static str,
    width: f32,
    saved: &str,
    view: &mut View,
    key: (String, String, &'static str),
) -> Option<String> {
    let (palette, locale) = (app.palette, app.locale);
    let mut typed = None;
    widgets::setting_row(ui, &palette, label, &fork_tr(locale, about), |ui| {
        let mut draft = view.drafts.get(&key).cloned();
        let mut text = draft.clone().unwrap_or_else(|| saved.to_owned());
        let response = ui.add(
            egui::TextEdit::singleline(&mut text)
                .id(ui.scope_id().with(&key))
                .fork_hint(ui, saved.to_owned())
                .font(theme::regular(13.0))
                .text_color(palette.text)
                .char_limit(64)
                .desired_width(width),
        );
        response.widget_info(|| {
            let mut info = egui::WidgetInfo::text_edit(ui.is_enabled(), saved, text.as_str(), "");
            info.label = Some(label.to_owned());
            info
        });
        if response.changed() {
            draft = Some(text);
        }
        if response.lost_focus() {
            typed = draft
                .take()
                .map(|draft| draft.trim().to_owned())
                .filter(|draft| draft != saved);
        }
        match draft {
            Some(draft) => drop(view.drafts.insert(key, draft)),
            None => drop(view.drafts.remove(&key)),
        }
    });
    typed
}

/// What a client needs: the links, the token, and what to type there.
fn reach(
    ui: &mut egui::Ui,
    app: &mut App,
    host: &Arc<Shared>,
    live: &Live,
    listener: &Listener,
    at: SocketAddr,
    waived: bool,
) {
    let (locale, palette) = (app.locale, app.palette);
    let copy = |ui: &mut egui::Ui, of: &str| {
        let text = fork_tr(locale, "Copy");
        let response = theme::soft_button(ui, &palette, Some(Icon::Copy), &text, false);
        response.widget_info(|| {
            let label = format!("{text}: {of}");
            egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label)
        });
        response.clicked()
    };
    let url = |path: &str| format!("http://{at}{path}");
    for link in &listener.links {
        let label = live.words(locale, &link.label);
        let url = url(&link.path);
        widgets::setting_row(ui, &palette, label, &url, |ui| {
            if copy(ui, label) {
                ui.ctx().copy_text(url.clone());
                app.toast(fork_tr(locale, "Copied"));
            }
        });
    }
    if let (Some(help), Some(first)) = (&listener.help, listener.links.first()) {
        // A command, so not for translating.
        let help = help.replace("{url}", &url(&first.path));
        let label = fork_tr(locale, "To type on the other side");
        widgets::setting_row(ui, &palette, &label, &help, |ui| {
            if copy(ui, &label) {
                ui.ctx().copy_text(help.clone());
                app.toast(fork_tr(locale, "Copied"));
            }
        });
    }
    if waived {
        return;
    }
    let label = fork_tr(locale, "Token");
    let about = fork_tr(
        locale,
        "Sent as “Authorization: Bearer” and the token. It is kept in the system's keyring, and a new one ends the old one at once.",
    );
    widgets::setting_row(ui, &palette, &label, &about, |ui| {
        ui.horizontal(|ui| {
            let text = fork_tr(locale, "Copy token");
            if theme::soft_button(ui, &palette, Some(Icon::Copy), &text, false).clicked()
                && let Some(token) = host.door_token(&live.id, &listener.id)
            {
                ui.ctx().copy_text(token.to_string());
                app.toast(fork_tr(locale, "Token copied"));
            }
            let text = fork_tr(locale, "New token");
            if theme::soft_button(ui, &palette, Some(Icon::Refresh), &text, false).clicked() {
                host.renew_door_token(&live.id, &listener.id);
            }
        });
    });
}

/// How a listener stands, and its address, also while that is closed.
fn stands(host: &Shared, live: &Live, listener: &Listener) -> (Config, State, SocketAddr) {
    let config = host.door_config(&live.id, &listener.id).unwrap_or_default();
    let state = host.door_state(&live.id, &listener.id);
    let at = match state {
        State::Closed(_) => config.opened().bound(listener),
        _ => config.bound(listener),
    };
    (config, state, at)
}

fn open_button(
    ui: &mut egui::Ui,
    app: &App,
    host: &Shared,
    live: &Live,
    listener: &Listener,
    at: SocketAddr,
) {
    let open = fork_tr(app.locale, "Open");
    let button = theme::soft_button(ui, &app.palette, None, &open, false);
    button.widget_info(|| {
        let label = format!("{open}: {at}");
        egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label)
    });
    if button.clicked() {
        host.open_door_again(&live.id, &listener.id);
    }
}

/// What can be opened again.
fn is_shut(state: &State) -> bool {
    matches!(state, State::Closed(Closed::AsBefore | Closed::Damaged))
}

/// The addresses of a plugin that stay closed until the user opens them, for
/// its row.
pub(super) fn closed(ui: &mut egui::Ui, app: &App, host: &Shared, live: &Live) {
    for listener in &live.manifest.listeners {
        let (_, state, at) = stands(host, live, listener);
        if !is_shut(&state) {
            continue;
        }
        let (line, bad) = state_line(app.locale, &state, at);
        let color = if bad {
            app.palette.warning
        } else {
            app.palette.secondary
        };
        wrapped(ui, &line, theme::regular(12.5), color);
        ui.push_id(&listener.id, |ui| {
            open_button(ui, app, host, live, listener, at);
        });
    }
}

/// Why a listener of this plugin could not start, a line each.
pub(super) fn lacks(locale: Locale, host: &Shared, live: &Live) -> Vec<String> {
    let listeners = live.manifest.listeners.iter();
    listeners
        .filter_map(|listener| {
            let (_, state, at) = stands(host, live, listener);
            let (text, wrong) = state_line(locale, &state, at);
            // Those are said beside what opens them.
            (wrong && !is_shut(&state)).then_some(text)
        })
        .collect()
}

/// The numbers nothing plugins send leaves from now, as far as is known: what
/// is in force is asked for while a page shows it.
pub(super) fn stopped(ui: &egui::Ui, app: &App) -> Vec<String> {
    VIEW.with_borrow_mut(|view| {
        follow(ui, app, &mut view.pace);
        let sheets = &view.pace.sheets;
        let accounts = app.accounts.iter().filter(|account| {
            let sheet = sheets.get(account.id.as_str());
            sheet.is_some_and(|sheet| stop_of(sheet.as_ref()).is_some())
        });
        accounts.map(number).collect()
    })
}

/// Whether something is typed on a plugin's page that leaving its field saves.
pub(super) fn is_typing(id: &str) -> bool {
    VIEW.with_borrow(|view| view.drafts.keys().any(|(plugin, ..)| plugin == id))
}

/// Drops what is typed and was not saved.
pub(super) fn forget() {
    VIEW.with_borrow_mut(|view| view.drafts.clear());
}

/// Takes in what the accounts answered, and asks them again when that is old.
fn follow(ui: &egui::Ui, app: &App, view: &mut Pace) {
    view.waiting
        .retain(|(account, answer)| match answer.try_recv() {
            Ok(answer) => {
                view.failed |= view.saving && answer.saved != Some(Saved::Done);
                view.sheets.insert(account.clone(), answer.sheet);
                false
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => true,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => false,
        });
    let now = ui.input(|input| input.time);
    if view.waiting.is_empty() && (view.asked == 0.0 || now - view.asked >= FRESH) {
        view.failed = false;
        ask(ui, app, view, || What::Read);
    }
}

/// Why nothing plugins send leaves the number this is of.
fn stop_of(sheet: Option<&Sheet>) -> Option<Stop> {
    match sheet {
        Some(sheet) => Stop::of(sheet.caps, sheet.stopped.as_ref()),
        None => Some(Stop::Unread),
    }
}

/// "Control the pace": one switch for every account, since the API sends from
/// all of them.
fn api_pace(ui: &mut egui::Ui, app: &mut App, view: &mut Pace) {
    let (locale, palette) = (app.locale, app.palette);
    follow(ui, app, view);
    let known: Vec<(String, &Option<Sheet>)> = app
        .accounts
        .iter()
        .filter_map(|account| Some((number(account), view.sheets.get(account.id.as_str())?)))
        .collect();
    if known.is_empty() {
        return;
    }
    let accounts: Vec<ApiAccount<'_>> = known
        .iter()
        .map(|(number, sheet)| {
            let sheet = sheet.as_ref();
            ApiAccount {
                number,
                unpaced: sheet.is_some_and(|sheet| sheet.settings.api_unpaced()),
                caps: sheet.map(|sheet| sheet.caps).unwrap_or_default(),
                stop: stop_of(sheet),
            }
        })
        .collect();
    let page = pacing::api_pace(&accounts);
    let was = accounts.iter().all(|account| !account.unpaced);
    let mut paced = was;
    let small = || theme::regular(12.5);
    let label = words(locale, &page.switch);
    widgets::setting_row(ui, &palette, &label, &words(locale, &page.about), |ui| {
        // With none that was read, nobody knows how it stands.
        if known.iter().any(|(_, sheet)| sheet.is_some()) {
            switch(ui, &mut paced, &label);
        }
    });
    for line in page.stops.iter().chain(&page.warnings) {
        wrapped(ui, &words(locale, line), small(), palette.danger);
    }
    for line in &page.ceilings {
        wrapped(ui, &words(locale, line), small(), palette.secondary);
    }
    if !(page.stops.is_empty() && page.ceilings.is_empty()) {
        let open = fork_tr(locale, "Change it under “The pace of what plugins send”");
        if theme::link(ui, open, small(), palette.accent).clicked() {
            super::open_page(app, super::At::Pace);
        }
    }
    if view.failed {
        let text = fork_tr(locale, "It could not be saved.");
        wrapped(ui, &text, small(), palette.danger);
    }
    if paced != was {
        // On at once. Off, once the numbers were read.
        view.asking = !paced;
        if paced {
            ask(ui, app, view, || What::ApiPaced {
                paced: true,
                confirmed: Vec::new(),
            });
        }
    }
    if view.asking && was {
        let asked = &page.confirmation;
        ui.add_space(6.0);
        wrapped(
            ui,
            &words(locale, &asked.title),
            theme::medium(13.0),
            palette.danger,
        );
        for line in &asked.lines {
            wrapped(ui, &words(locale, line), small(), palette.text);
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let accept = words(locale, &asked.accept);
            if theme::soft_button(ui, &palette, None, &accept, false).clicked() {
                view.asking = false;
                ask(ui, app, view, || What::ApiPaced {
                    paced: false,
                    confirmed: asked.asks.clone(),
                });
            }
            let cancel = fork_tr(locale, "Cancel");
            if theme::soft_button(ui, &palette, None, &cancel, false).clicked() {
                view.asking = false;
            }
        });
    } else {
        view.asking = false;
    }
    ui.add_space(8.0);
}

/// Has every account's worker do the same.
fn ask(ui: &egui::Ui, app: &App, view: &mut Pace, what: impl Fn() -> What) {
    view.waiting.clear();
    view.saving = !matches!(what(), What::Read);
    for account in &app.accounts {
        let (sender, receiver) = channel();
        let ctx = ui.ctx().clone();
        let op = pace::Op {
            what: what(),
            reply: Box::new(move |answer| {
                if sender.send(answer).is_ok() {
                    ctx.request_repaint();
                }
            }),
        };
        account
            .backend
            .send(Command::Plugin(Box::new(Op::Pace(op))));
        view.waiting
            .push((account.id.as_str().to_owned(), receiver));
    }
    view.asked = ui.input(|input| input.time).max(f64::MIN_POSITIVE);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::AppDirs;
    use crate::settings::Settings;

    /// The texts of the switch's part of the page.
    fn pace_of(stop: Option<Stop>, locale: Locale) -> String {
        let folder = tempfile::tempdir().unwrap();
        let (mut app, _) = App::headless(AppDirs::under(folder.path()), Settings::default());
        app.locale = locale;
        asks_for_demo(&app, false, stop, None);
        drawn(&mut app)
    }

    fn drawn(app: &mut App) -> String {
        fn texts(shape: &egui::Shape, all: &mut Vec<String>) {
            match shape {
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| texts(shape, all)),
                egui::Shape::Text(text) => all.push(text.galley.text().to_owned()),
                _ => {}
            }
        }
        let ctx = egui::Context::default();
        theme::install(&ctx);
        theme::apply(&ctx, &app.palette);
        let mut output = ctx.run_ui(Default::default(), |ui| {
            VIEW.with_borrow_mut(|view| api_pace(ui, app, &mut view.pace));
        });
        output.textures_delta.clear();
        let mut all = Vec::new();
        output
            .shapes
            .iter()
            .for_each(|clipped| texts(&clipped.shape, &mut all));
        all.join("\n")
    }

    #[test]
    fn a_stopped_number_is_said_to_be_with_the_way_to_start_it() {
        for (stop, why) in [
            (Stop::User, "because you turned on"),
            (Stop::Refused, "because WhatsApp refused"),
        ] {
            let page = pace_of(Some(stop), Locale::English);
            assert!(
                page.contains("sending is stopped") && page.contains(why),
                "{page}"
            );
            assert!(
                page.contains("Change it under") && !page.contains("still at most"),
                "{page}"
            );
            let page = pace_of(Some(stop), Locale::PortugueseBrazil);
            assert!(page.contains("os envios estão parados"), "{page}");
        }
        let page = pace_of(None, Locale::English);
        assert!(
            !page.contains("is stopped") && page.contains("still at most"),
            "{page}"
        );
    }

    #[test]
    fn a_link_names_an_address_a_client_can_ask() {
        for (at, seen) in [
            ("0.0.0.0:8765", "127.0.0.1:8765"),
            ("[::]:8765", "[::1]:8765"),
            ("127.0.0.1:8765", "127.0.0.1:8765"),
            ("192.168.0.7:1024", "192.168.0.7:1024"),
        ] {
            assert_eq!(reached(at.parse().unwrap()).to_string(), seen);
        }
    }

    /// What was read before says nothing of now.
    #[test]
    fn a_number_that_cannot_be_read_is_said_to_send_nothing() {
        let folder = tempfile::tempdir().unwrap();
        let (mut app, _) = App::headless(AppDirs::under(folder.path()), Settings::default());
        app.locale = Locale::English;
        asks_for_demo(&app, false, None, None);
        let (sender, receiver) = channel();
        let unread = Answer {
            sheet: None,
            saved: None,
        };
        assert!(sender.send(unread).is_ok());
        let id = app.accounts[0].id.as_str().to_owned();
        VIEW.with_borrow_mut(|view| view.pace.waiting.push((id, receiver)));
        let page = drawn(&mut app);
        assert!(
            page.contains("Nothing plugins send leaves until they can"),
            "{page}"
        );
        for wrong in ["still at most", "one right after", "could not be saved"] {
            assert!(!page.contains(wrong), "{page}");
        }
    }
}
