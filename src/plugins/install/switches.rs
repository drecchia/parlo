//! A plugin that is on is on: none has a second switch of its own for that. Some
//! had, and who left one off while the plugin was on was not using it. An update
//! that takes such a switch away starts nothing: it turns the plugin itself off,
//! once.

use std::net::SocketAddr;

use semver::Version;
use serde_json::Value;

use super::super::consent::{Consent, Gate};
use super::super::data;
use super::super::data::settings;
use super::super::doors::{Config, OPENS, key_of};
use super::super::host::files::OpenDatabases;
use super::super::legacy::app::not_taken_over;
use super::super::legacy::calls;
use super::super::manifest::doors::Listener;
use super::super::manifest::{EventEntry, Manifest};
use super::super::types::draft;
use super::registry::OwnSwitch;

/// A plugin that had a switch of its own.
struct Switch {
    plugin: &'static str,
    key: &'static str,
    /// The first version that has none, or whose starts on.
    until: Version,
    now: Now,
}

enum Now {
    /// The plugin's own switch says it.
    Gone,
    /// The same, and it was the one that let the plugin hear calls.
    Hears,
    /// It is still there, for each chat too, and is on until the user turns it
    /// off.
    StartsOn,
}

const fn version(minor: u64, patch: u64) -> Version {
    Version::new(0, minor, patch)
}

static SWITCHES: [Switch; 8] = [
    Switch {
        plugin: "parlo.translation",
        key: "enabled",
        until: version(0, 3),
        now: Now::Gone,
    },
    Switch {
        plugin: "parlo.tone-guard",
        key: "enabled",
        until: version(0, 3),
        now: Now::Gone,
    },
    Switch {
        plugin: "parlo.message-history",
        key: "enabled",
        until: version(0, 3),
        now: Now::Gone,
    },
    Switch {
        plugin: calls::PLUGIN,
        key: "enabled",
        until: version(0, 3),
        now: Now::Hears,
    },
    Switch {
        plugin: "parlo.status-check",
        key: "checking",
        until: version(1, 1),
        now: Now::Gone,
    },
    Switch {
        plugin: "parlo.undo-send",
        key: "hold",
        until: version(1, 1),
        now: Now::StartsOn,
    },
    Switch {
        plugin: "parlo.typo-fix",
        key: "fix",
        until: version(1, 1),
        now: Now::StartsOn,
    },
    Switch {
        plugin: "parlo.agent-signature",
        key: "signature",
        until: version(1, 1),
        now: Now::StartsOn,
    },
];

/// The switch an update from one version to the other does something about.
fn crossed(plugin: &str, from: &Version, to: &Version) -> Option<&'static Switch> {
    let mut switches = SWITCHES.iter().filter(|switch| switch.plugin == plugin);
    switches.find(|switch| *from < switch.until && *to >= switch.until)
}

/// What the user agreed to, as this update finds it. That a plugin did something
/// only with its own switch on is no reason to ask them again: with that off, the
/// plugin is off after it, or the switch is.
pub fn agreed(consent: &Consent, from: &Version, to: &Version) -> Option<Consent> {
    let switch = crossed(&consent.plugin, from, to)?;
    Some(consent.with_gates(|gate| match switch.now {
        _ if gate.key != switch.key => Some(gate),
        Now::StartsOn => Some(Gate {
            starts_on: true,
            ..gate
        }),
        Now::Gone | Now::Hears => None,
    }))
}

/// The settings could not be read or written: nothing may change until they can.
#[derive(Debug)]
pub struct CannotRead;

/// What is saved under a key for the app.
enum Saved {
    Nothing,
    /// By the feature the plugin takes the place of, and not taken over yet.
    Before(Value),
    Own(Value),
}

/// One that is damaged says nothing, and is an error here.
fn saved(databases: &dyn OpenDatabases, plugin: &str, key: &str) -> Result<Saved, CannotRead> {
    let app = databases.app(false).map_err(|_| CannotRead)?;
    if let Some(app) = &app
        && let Some(own) = settings::value(app, plugin, key, "").map_err(|_| CannotRead)?
    {
        return Ok(Saved::Own(own));
    }
    let before = not_taken_over(app.as_ref(), plugin, key).map_err(|_| CannotRead)?;
    Ok(before.map_or(Saved::Nothing, Saved::Before))
}

fn save(
    databases: &dyn OpenDatabases,
    plugin: &str,
    key: &str,
    value: Option<&Value>,
) -> Result<(), CannotRead> {
    let app = databases.app(value.is_some()).map_err(|_| CannotRead)?;
    let Some(app) = app else {
        return Ok(());
    };
    let saved: Result<(), data::Error> =
        settings::set_setting(&app, plugin, key, None, value, |_| Ok(()));
    saved.map_err(|_| CannotRead)
}

/// Before a plugin that is on goes from one version to another, without a word
/// of the user's. Whether it is to be off after it. What else it takes for the
/// plugin to go on as it did is saved.
pub fn updates(
    databases: &dyn OpenDatabases,
    plugin: &str,
    from: &Version,
    to: &Version,
) -> Result<bool, CannotRead> {
    let Some(switch) = crossed(plugin, from, to) else {
        return Ok(false);
    };
    let was = saved(databases, plugin, switch.key)?;
    let was_on = matches!(
        &was,
        Saved::Own(Value::Bool(true)) | Saved::Before(Value::Bool(true))
    );
    match (&switch.now, was) {
        (Now::StartsOn, Saved::Nothing) => {
            save(databases, plugin, switch.key, Some(&false.into())).map(|()| false)
        }
        (Now::StartsOn, _) => Ok(false),
        // The user read what it means to record a call when they turned it on.
        // What the feature before it had is no such yes.
        (Now::Hears, Saved::Own(Value::Bool(true))) => {
            save(databases, plugin, calls::ALLOWED, Some(&true.into())).map(|()| false)
        }
        (Now::Gone | Now::Hears, _) => Ok(!was_on),
    }
}

/// Whether a plugin of this manifest has nothing left to turn on once it is on,
/// though the feature before it had a switch.
pub fn starts_at_once(manifest: &Manifest) -> bool {
    let mut switches = SWITCHES
        .iter()
        .filter(|switch| switch.plugin == manifest.id);
    let gone = |switch: &Switch| {
        let mut settings = manifest.settings.iter();
        !matches!(switch.now, Now::StartsOn) && settings.all(|setting| setting.key != switch.key)
    };
    !manifest.listeners.is_empty() || switches.any(gone)
}

/// Whether to answer at an address is all a plugin does. Such a one is in use
/// only while one of them is open.
pub fn only_listens(manifest: &Manifest) -> bool {
    // To follow what it answers of, and nothing by itself.
    const NO_WORK: [&str; 4] = [
        draft::APP_STARTED,
        draft::ACCOUNT_CHANGED,
        draft::TICKET_CHANGED,
        draft::SETTINGS_CHANGED,
    ];
    let works = |entry: &EventEntry| !NO_WORK.contains(&entry.event);
    !manifest.listeners.is_empty()
        && manifest.cli.is_empty()
        && manifest.hooks.is_empty()
        && manifest.contributes.is_empty()
        && manifest.calls_audio.is_none()
        && manifest.provides.is_empty()
        && manifest.consumes.is_empty()
        && !manifest.events.iter().any(works)
}

/// Whether every listener was left closed. One nobody can read counts for none.
pub fn are_closed(databases: &dyn OpenDatabases, manifest: &Manifest) -> Result<bool, CannotRead> {
    let plugin = &manifest.id;
    let opens = matches!(saved(databases, plugin, OPENS)?, Saved::Own(_));
    for listener in &manifest.listeners {
        let is_open = match saved(databases, plugin, &key_of(&listener.id))? {
            Saved::Nothing => opens,
            Saved::Before(before) => {
                opens || Config::read(Some(&before)).is_some_and(|before| before.on)
            }
            Saved::Own(saved) => Config::read(Some(&saved)).ok_or(CannotRead)?.on,
        };
        if is_open {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Opens a listener with what is saved of it. Answers the address it leaves, when
/// that was for other computers. `takes_over`: the plugin comes with Parlo, and
/// gets what a feature before it had.
pub fn open(
    databases: &dyn OpenDatabases,
    plugin: &str,
    listener: &Listener,
    takes_over: bool,
) -> Result<Option<SocketAddr>, CannotRead> {
    let key = key_of(&listener.id);
    let was = match databases.app(false).map_err(|_| CannotRead)? {
        None => None,
        // What is damaged is made anew.
        Some(app) => settings::saved_or_damaged(&app, plugin, &key).map_err(|_| CannotRead)?,
    };
    if was.is_none() && takes_over && matches!(saved(databases, plugin, &key)?, Saved::Before(_)) {
        // It is taken over later, with its token.
        return save(databases, plugin, OPENS, Some(&true.into())).map(|()| None);
    }
    let was = Config::read(was.as_ref()).unwrap_or_default();
    let now = was.opened();
    save(databases, plugin, &key, Some(&now.saved()))?;
    Ok((now.address != was.address).then(|| was.bound(listener)))
}

/// Where it is kept why an update turned a plugin off.
const WHY: &str = "@own-switch-off";

pub fn keep_why(
    databases: &dyn OpenDatabases,
    plugin: &str,
    why: Option<OwnSwitch>,
) -> Result<(), CannotRead> {
    let why = why.map(|why| serde_json::to_value(why).unwrap_or_default());
    save(databases, plugin, WHY, why.as_ref())
}

/// The plugins an update turned off, as long as the user said nothing of them
/// here since.
pub fn kept_why(databases: &dyn OpenDatabases) -> Result<Vec<(String, OwnSwitch)>, CannotRead> {
    let Some(app) = databases.app(false).map_err(|_| CannotRead)? else {
        return Ok(Vec::new());
    };
    let (saved, _) = settings::settings(&app).map_err(|_| CannotRead)?;
    let why = saved.into_iter().filter(|saved| saved.key == WHY);
    Ok(why
        .filter_map(|saved| Some((saved.plugin, serde_json::from_value(saved.value).ok()?)))
        .collect())
}

/// What it means to record a call is said each time a plugin that hears them is
/// turned on.
pub fn forget_allowed(databases: &dyn OpenDatabases, plugin: &str) -> Result<(), CannotRead> {
    save(databases, plugin, calls::ALLOWED, None)
}
