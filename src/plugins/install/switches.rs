//! A plugin that is on is on: none has a second switch of its own for that. Some
//! had, and who left one off while the plugin was on was not using it. An update
//! that takes such a switch away starts nothing: it turns the plugin itself off,
//! once.

use semver::Version;
use serde_json::Value;

use super::super::consent::{Consent, Gate};
use super::super::data;
use super::super::data::settings;
use super::super::host::files::OpenDatabases;
use super::super::legacy::app::not_taken_over;
use super::super::legacy::calls;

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

/// What is saved under a key for the app, or what the feature the plugin takes
/// the place of had there.
fn saved(
    databases: &dyn OpenDatabases,
    plugin: &str,
    key: &str,
) -> Result<Option<Value>, CannotRead> {
    let Some(app) = databases.app(false).map_err(|_| CannotRead)? else {
        return Ok(None);
    };
    match settings::saved_or_damaged(&app, plugin, key).map_err(|_| CannotRead)? {
        None => not_taken_over(&app, plugin, key).map_err(|_| CannotRead),
        value => Ok(value),
    }
}

/// The settings could not be read or written: nothing may change until they can.
#[derive(Debug)]
pub struct CannotRead;

/// Before a plugin that is on goes from one version to another. Whether it is
/// to be off after it. What else it takes for the plugin to go on as it did is
/// saved.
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
    let save = |key: &str, value: bool| {
        let app = databases.app(true).ok().flatten().ok_or(CannotRead)?;
        let saved: Result<(), data::Error> =
            settings::set_setting(&app, plugin, key, None, Some(&value.into()), |_| Ok(()));
        saved.map_err(|_| CannotRead)
    };
    match (&switch.now, was) {
        (Now::StartsOn, None) => save(switch.key, false).map(|()| false),
        (Now::StartsOn, Some(_)) => Ok(false),
        // The user read what it means to record a call when they turned it on.
        (Now::Hears, Some(Value::Bool(true))) => save(calls::ALLOWED, true).map(|()| false),
        (Now::Gone, Some(Value::Bool(true))) => Ok(false),
        (Now::Gone | Now::Hears, _) => Ok(true),
    }
}

/// Whether an update to this version saves something.
pub fn saves(plugin: &str) -> bool {
    SWITCHES.iter().any(|switch| switch.plugin == plugin)
}

/// Whether all of these listeners were open, in a Parlo that had a switch beside
/// each.
pub fn were_open<'a>(
    databases: &dyn OpenDatabases,
    plugin: &str,
    mut listeners: impl Iterator<Item = &'a str>,
) -> Result<bool, CannotRead> {
    listeners.try_fold(true, |all, listener| {
        let key = super::super::doors::key_of(listener);
        let saved = saved(databases, plugin, &key)?;
        Ok(all && super::super::doors::was_on(saved.as_ref()))
    })
}
