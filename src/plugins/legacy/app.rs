//! The part of an adoption that is about no account, in the plugins' own
//! database: the settings copied by [`snapshot`], how far each plugin got, and
//! what the user is told before.

use std::collections::BTreeMap;
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use zeroize::Zeroizing;

use super::archive::step;
use super::{Address, Chosen, Feature, calls, snapshot, tools};
use crate::llm_providers::{self, Kind, Provider, ProviderId, keys};
use crate::plugins::authorize::{Grant, Scope};
use crate::plugins::data::Error;
use crate::plugins::data::settings;
use crate::plugins::doors::{self, Rules};
use crate::plugins::exits::secrets::Keyring;
use crate::plugins::manifest::Setting;
use crate::plugins::types::{Arg, Label, code};

/// One row for each plugin and account, and one without an account for what is
/// the app's. `providers` are those made for keys of the feature's own, until
/// they are in Settings > Providers. `access` is what the plugin was allowed to
/// see when it was handed the rest.
const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS plugin_legacy (
    plugin TEXT NOT NULL,
    account TEXT NOT NULL,
    data TEXT NOT NULL,
    state TEXT NOT NULL DEFAULT 'waiting',
    providers TEXT,
    access TEXT,
    PRIMARY KEY (plugin, account)
);
";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
    /// Nothing was written yet.
    Waiting,
    /// The settings are the plugin's. It has the rest still to file.
    Written,
    /// It filed the rest, but for what it was not allowed to see or could not
    /// keep.
    Partly,
    Finished,
    /// And the old keys are gone.
    Clean,
}

impl State {
    fn word(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Written => "written",
            Self::Partly => "partly",
            Self::Finished => "finished",
            Self::Clean => "clean",
        }
    }

    fn read(word: &str) -> Self {
        match word {
            "waiting" => Self::Waiting,
            "written" => Self::Written,
            "partly" => Self::Partly,
            "clean" => Self::Clean,
            _ => Self::Finished,
        }
    }
}

/// What a plugin takes over, as its host knows it.
#[derive(Clone, Debug, Default)]
pub(crate) struct Old {
    /// Its keys of `settings.json`.
    pub app: Value,
    /// Those of each account's file.
    pub accounts: BTreeMap<String, Value>,
}

/// What of the chats a plugin may see.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Access {
    scope: Scope,
    locked_chats: bool,
}

impl Access {
    pub fn of(grant: &Grant) -> Self {
        Self {
            scope: grant.scope.clone(),
            locked_chats: grant.sees_locked(),
        }
    }

    /// Whether the chat of the account is among those the plugin may use.
    pub fn covers(&self, account: &str, chat: &str) -> bool {
        match &self.scope {
            Scope::EveryAccount => true,
            Scope::Accounts(accounts) => accounts.contains(account),
            Scope::Chats(chats) => chats.get(account).is_some_and(|chats| chats.contains(chat)),
        }
    }

    /// Whether there is something it covers and `then` did not.
    fn is_wider_than(&self, then: &Self) -> bool {
        let further = match (&self.scope, &then.scope) {
            (_, Scope::EveryAccount) => false,
            (Scope::EveryAccount, _) => true,
            (Scope::Accounts(now), Scope::Accounts(then)) => !now.is_subset(then),
            (Scope::Chats(now), Scope::Chats(then)) => now
                .iter()
                .any(|(account, now)| then.get(account).is_none_or(|then| !now.is_subset(then))),
            (Scope::Accounts(_), Scope::Chats(_)) => true,
            (Scope::Chats(now), Scope::Accounts(then)) => {
                now.keys().any(|account| !then.contains(account))
            }
        };
        further || (self.locked_chats && !then.locked_chats)
    }
}

fn no_file(_: std::io::Error) -> Error {
    Error::new(
        code::FAILED,
        "the settings kept from before could not be read",
    )
}

/// What the file of the user's own still holds for a plugin.
pub(crate) fn in_the_file(folder: &Path, plugin: &str) -> Old {
    let mut snapshot = snapshot::read(folder).ok().flatten().unwrap_or_default();
    Old {
        app: snapshot.app.remove(plugin).unwrap_or_default(),
        accounts: snapshot
            .accounts
            .into_iter()
            .filter_map(|(account, mut kept)| Some((account, kept.remove(plugin)?)))
            .collect(),
    }
}

/// Moves the file into the database: written, read back, and only then taken
/// out of the file. What is there already stays.
pub(crate) fn move_in(app: &Connection, folder: &Path) -> Result<(), Error> {
    app.execute_batch(SCHEMA)?;
    let Some(snapshot) = snapshot::read(folder).map_err(no_file)? else {
        return Ok(());
    };
    forget_gone(app, &snapshot)?;
    let of_app = snapshot.app.iter().map(|(plugin, old)| (plugin, "", old));
    let of_accounts = snapshot.accounts.iter().flat_map(|(account, kept)| {
        kept.iter()
            .map(move |(plugin, old)| (plugin, account.as_str(), old))
    });
    let rows: Vec<_> = of_app.chain(of_accounts).collect();
    step(|| -> Result<(), Error> {
        let transaction = app.unchecked_transaction()?;
        for (plugin, account, old) in &rows {
            transaction.execute(
                "INSERT INTO plugin_legacy (plugin, account, data) VALUES (?1, ?2, ?3)
                 ON CONFLICT DO NOTHING",
                params![plugin, account, old.to_string()],
            )?;
        }
        transaction.commit()?;
        Ok(())
    })?;
    for (plugin, account, _) in &rows {
        let there: bool = app.query_row(
            "SELECT EXISTS(SELECT 1 FROM plugin_legacy WHERE plugin = ?1 AND account = ?2
                AND json_valid(data))",
            params![plugin, account],
            |row| row.get(0),
        )?;
        if !there {
            return Err(no_file(std::io::ErrorKind::InvalidData.into()));
        }
    }
    snapshot::moved(folder).map_err(no_file)
}

/// An account that was unlinked while the host was not there to hear it.
fn forget_gone(app: &Connection, snapshot: &snapshot::Snapshot) -> Result<(), Error> {
    for account in &snapshot.gone {
        forget_account(app, account)?;
    }
    Ok(())
}

/// What is kept for a plugin, and how far it is.
pub(crate) fn read(app: &Connection, plugin: &str) -> Result<(Old, State), Error> {
    let there: bool = app.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name = 'plugin_legacy')",
        [],
        |row| row.get(0),
    )?;
    let (mut old, mut state) = (Old::default(), State::Waiting);
    if !there {
        return Ok((old, state));
    }
    let mut rows =
        app.prepare("SELECT account, data, state FROM plugin_legacy WHERE plugin = ?1")?;
    let rows = rows.query_map([plugin], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
        ))
    })?;
    for row in rows {
        let (account, data, word) = row?;
        let data = serde_json::from_str(&data).unwrap_or_default();
        if account.is_empty() {
            (old.app, state) = (data, State::read(&word));
        } else {
            old.accounts.insert(account, data);
        }
    }
    Ok((old, state))
}

/// What a feature had under the key of a plugin's setting, while the plugin has
/// not taken it over.
pub(in crate::plugins) fn not_taken_over(
    app: Option<&Connection>,
    plugin: &str,
    key: &str,
) -> Result<Option<Value>, Error> {
    let Some(feature) = super::left_to(plugin) else {
        return Ok(None);
    };
    let (old, state) = match app {
        Some(app) => read(app, plugin)?,
        // Nothing was ever saved, by nobody.
        None => (Old::default(), State::Waiting),
    };
    if state != State::Waiting {
        return Ok(None);
    }
    if let Some(door) = feature.door.as_ref().filter(|door| door.setting == key) {
        return Ok(Some((door.of)(&old.app).saved()));
    }
    let mut known = feature.app.iter().filter(|(_, setting, _)| *setting == key);
    Ok(known.find_map(|(place, _, turn)| turn.turn(old.app.pointer(place)?)))
}

pub(crate) fn set_state(app: &Connection, plugin: &str, state: State) -> Result<(), Error> {
    step(|| write_state(app, plugin, state))?;
    Ok(())
}

/// The plugin filed what it was handed. `access` is what it could see then.
pub(crate) fn finish(
    app: &Connection,
    plugin: &str,
    partly: bool,
    access: &Access,
) -> Result<(), Error> {
    let state = if partly {
        State::Partly
    } else {
        State::Finished
    };
    let access = serde_json::to_string(access)
        .map_err(|_| Error::new(code::FAILED, "what it may see could not be written"))?;
    step(|| -> Result<(), Error> {
        let transaction = app.unchecked_transaction()?;
        write_state(app, plugin, state)?;
        app.execute(
            "UPDATE plugin_legacy SET access = ?2 WHERE plugin = ?1 AND account = ''",
            [plugin, &access],
        )?;
        transaction.commit()?;
        Ok(())
    })
}

/// Whether the plugin may see more by now than when it was handed the rest,
/// and rows were left out then.
pub(crate) fn may_see_more(app: &Connection, plugin: &str, now: &Access) -> Result<bool, Error> {
    if read(app, plugin)?.1 != State::Partly {
        return Ok(false);
    }
    let access: Option<String> = app.query_row(
        "SELECT access FROM plugin_legacy WHERE plugin = ?1 AND account = ''",
        [plugin],
        |row| row.get(0),
    )?;
    let then: Option<Access> = access.and_then(|access| serde_json::from_str(&access).ok());
    Ok(then.is_none_or(|then| now.is_wider_than(&then)))
}

fn write_state(app: &Connection, plugin: &str, state: State) -> rusqlite::Result<()> {
    app.execute(
        "INSERT INTO plugin_legacy (plugin, account, data, state) VALUES (?1, '', 'null', ?2)
         ON CONFLICT (plugin, account) DO UPDATE SET state = excluded.state",
        [plugin, state.word()],
    )?;
    Ok(())
}

/// An account was unlinked or removed.
pub(crate) fn forget_account(app: &Connection, account: &str) -> Result<(), Error> {
    app.execute_batch(SCHEMA)?;
    app.execute(
        "DELETE FROM plugin_legacy WHERE account = ?1 AND account <> ''",
        [account],
    )?;
    Ok(())
}

/// Where a feature that had an address of its own sends things from now on.
#[derive(Debug)]
pub(crate) enum Goes {
    /// To the provider that is there with that address.
    To(Provider),
    /// To a new one, which takes the feature's key along.
    New(Provider),
    /// Nowhere until the user picks one: this was the address.
    Nowhere(String),
}

/// Decides it for each address the feature had left, by the rule its own
/// branch used. Reads the keyring only where the branch did, and no key leaves
/// this function.
pub(crate) fn addresses(
    feature: &Feature,
    old: &Value,
    providers: &[Provider],
) -> Result<Vec<(&'static str, Goes)>, Error> {
    let mut known = providers.to_vec();
    let mut goes = Vec::new();
    for address in feature.addresses {
        let place = feature
            .app
            .iter()
            .find(|(_, setting, _)| *setting == address.setting);
        let chosen = place.and_then(|(place, ..)| old.pointer(place));
        let Some(wanted) = (address.of)(old).filter(|_| chosen.is_none_or(Value::is_null)) else {
            continue;
        };
        let wanted = llm_providers::normalize_endpoint(&wanted);
        let mut there = known.iter().filter(|provider| {
            llm_providers::normalize_endpoint(&provider.endpoint).eq_ignore_ascii_case(&wanted)
        });
        let found = there.next().cloned();
        // A branch that made providers itself took the first of several. The
        // others asked.
        let one = address.key.is_some() || there.next().is_none();
        let new = match (&found, address.key) {
            (None, Some(entry)) => made_of(address, entry, &wanted, &known)?,
            _ => None,
        };
        goes.push((
            address.setting,
            match (found.filter(|_| one), new) {
                (Some(provider), _) => Goes::To(provider),
                (None, Some(provider)) => {
                    known.push(provider.clone());
                    Goes::New(provider)
                }
                (None, None) => Goes::Nowhere(wanted),
            },
        ));
    }
    Ok(goes)
}

/// A provider for a key of the feature's own, if there is one, and saved for
/// this very address.
fn made_of(
    address: &Address,
    entry: &str,
    wanted: &str,
    known: &[Provider],
) -> Result<Option<Provider>, Error> {
    let saved = old_key(entry)?;
    let origin = llm_providers::origin(wanted);
    if saved.is_none_or(|saved| saved.key.trim().is_empty() || saved.origin != origin) {
        return Ok(None);
    }
    let taken = |name: &str| {
        let name = crate::util::search_key(name);
        known
            .iter()
            .any(|provider| crate::util::search_key(provider.name.trim()) == name)
    };
    let mut name = address.name.to_owned();
    let mut next = 2;
    while taken(&name) {
        name = format!("{} ({next})", address.name);
        next += 1;
    }
    let kind = Kind::ALL
        .into_iter()
        .filter(|kind| *kind != Kind::Local)
        .find(|kind| llm_providers::origin(kind.default_endpoint()) == origin)
        .unwrap_or(Kind::Local);
    Ok(Some(Provider {
        id: ProviderId::new(),
        name,
        kind,
        endpoint: wanted.to_owned(),
    }))
}

/// Writes what the app's settings said where the plugin declares it, unless
/// that was done. What the user chose in the plugin since stays. Answers the
/// providers made for keys of the feature's own that are not among `providers`
/// yet, for whoever keeps those. `keyring` is where the plugins' addresses are.
pub(crate) fn adopt(
    app: &Connection,
    feature: &Feature,
    declared: &[Setting],
    providers: &[Provider],
    keyring: &dyn Keyring,
) -> Result<Vec<Provider>, Error> {
    let plugin = feature.plugin;
    let (mut old, state) = read(app, plugin)?;
    if state != State::Waiting {
        return missing(app, plugin, providers);
    }
    // Written before the keyring is, so that a second try finds the same ones
    // and no key is ever left under a name nobody knows.
    let made: Option<Vec<(String, Provider)>> = made(app, plugin)?;
    let goes = match made {
        Some(made) => made
            .into_iter()
            .map(|(setting, provider)| (setting, Goes::New(provider)))
            .collect(),
        None => {
            let goes: Vec<(String, Goes)> = addresses(feature, &old.app, providers)?
                .into_iter()
                .map(|(setting, goes)| (setting.to_owned(), goes))
                .collect();
            let made: Vec<(&String, &Provider)> = goes
                .iter()
                .filter_map(|(setting, goes)| match goes {
                    Goes::New(provider) => Some((setting, provider)),
                    _ => None,
                })
                .collect();
            if !made.is_empty() {
                let made = serde_json::to_string(&made)
                    .map_err(|_| Error::new(code::FAILED, "a provider could not be written"))?;
                step(|| {
                    app.execute(
                        "UPDATE plugin_legacy SET providers = ?2 WHERE plugin = ?1 AND account = ''",
                        [plugin, &made],
                    )
                })?;
            }
            goes
        }
    };
    let mut chosen: Vec<Chosen> = Vec::new();
    for (place, setting, turn) in feature.app {
        let Some(declared) = declared.iter().find(|declared| declared.key == *setting) else {
            continue;
        };
        let value = old
            .app
            .pointer(place)
            .and_then(|old| turn.turn(old))
            .filter(|value| declared.takes(value) && *value != declared.default);
        // Only a feature that had not chosen a provider goes by its address.
        let value = value.or_else(|| {
            goes.iter().find_map(|(of, goes)| match goes {
                Goes::To(provider) | Goes::New(provider) if of == setting => {
                    Some(provider.id.as_str().into())
                }
                _ => None,
            })
        });
        if let Some(value) = value {
            let listens = plugin == calls::PLUGIN && *setting == calls::SWITCH;
            let setting = if listens { calls::NOTICE } else { *setting };
            chosen.push((String::new(), setting, value));
        }
    }
    for (setting, goes) in &goes {
        let address = feature
            .addresses
            .iter()
            .find(|address| address.setting == setting);
        if let (Goes::New(provider), Some(entry)) = (goes, address.and_then(|a| a.key)) {
            copy_key(entry, provider)?;
        }
    }
    if let Some(door) = &feature.door {
        let was = (door.of)(&old.app);
        if door.despite_lock && was.on {
            let rules = Rules { despite_lock: true };
            let rules = serde_json::to_value(rules).unwrap_or_default();
            chosen.push((String::new(), doors::RULES, rules));
        }
        // The user has turned the plugin on since.
        let opens = settings::saved_or_damaged(app, plugin, doors::OPENS)?.is_some();
        let config = if opens { was.opened() } else { was };
        chosen.push((String::new(), door.setting, config.saved()));
    }
    let mut list = None;
    if plugin == tools::PLUGIN {
        tools::give_ids(app, &mut old.app)?;
        list = tools::listed(app, keyring, &old.app, declared)?;
        chosen.extend(
            list.iter()
                .map(|(key, all)| (String::new(), *key, all.clone())),
        );
    }
    step(|| {
        settings::take_over(app, plugin, &chosen, |app| {
            if let Some(list) = &list {
                tools::replace(app, list)?;
            }
            write_state(app, plugin, State::Written)
        })
    })?;
    missing(app, plugin, providers)
}

/// A key of the feature's own. One that is not text is none, as it was for the
/// feature.
pub(crate) fn old_key(entry: &str) -> Result<Option<keys::Saved>, Error> {
    match keys::read_named(entry) {
        Err(why) if why == keys::NOT_TEXT => Ok(None),
        Err(_) => Err(Error::new(code::KEYRING_UNAVAILABLE, keys::LOCKED).retryable()),
        Ok(saved) => Ok(saved),
    }
}

/// The token of a feature's own. One that is not text is none.
pub(crate) fn old_token(
    keyring: &dyn Keyring,
    entry: &str,
) -> Result<Option<Zeroizing<String>>, Error> {
    let locked = |_| Error::new(code::KEYRING_UNAVAILABLE, keys::LOCKED).retryable();
    let saved = keyring.get(entry).map_err(locked)?;
    Ok(saved.and_then(|saved| {
        let text = std::str::from_utf8(&saved).ok()?;
        Some(Zeroizing::new(text.to_owned()))
    }))
}

/// Saves the feature's key as the provider's. The old entry stays.
fn copy_key(entry: &str, provider: &Provider) -> Result<(), Error> {
    let unavailable = |why| Error::new(code::KEYRING_UNAVAILABLE, why).retryable();
    let Some(saved) = old_key(entry)? else {
        // Deleted since: the provider is there, and asks for one.
        return Ok(());
    };
    step(|| keys::save(&provider.id, &saved.origin, &saved.key).map_err(unavailable))
}

/// The providers made for this plugin, by the setting they are for.
fn made(app: &Connection, plugin: &str) -> Result<Option<Vec<(String, Provider)>>, Error> {
    let made: Option<Option<String>> = app
        .query_row(
            "SELECT providers FROM plugin_legacy WHERE plugin = ?1 AND account = ''",
            [plugin],
            |row| row.get(0),
        )
        .optional()?;
    Ok(made
        .flatten()
        .and_then(|made| serde_json::from_str(&made).ok()))
}

/// Those of them that are not in Settings > Providers. Once all were seen
/// there, they are the user's, who may delete them.
fn missing(app: &Connection, plugin: &str, providers: &[Provider]) -> Result<Vec<Provider>, Error> {
    let Some(mut made) = made(app, plugin)? else {
        return Ok(Vec::new());
    };
    made.retain(|(_, made)| !providers.iter().any(|provider| provider.id == made.id));
    if made.is_empty() {
        step(|| {
            app.execute(
                "UPDATE plugin_legacy SET providers = NULL WHERE plugin = ?1 AND account = ''",
                [plugin],
            )
        })?;
    }
    Ok(made.into_iter().map(|(_, provider)| provider).collect())
}

/// The user deleted a provider that was made for a plugin: it is not made
/// again.
pub(crate) fn drop_made(app: &Connection, id: &ProviderId) -> Result<(), Error> {
    for feature in &super::FEATURES {
        let Some(mut made) = made(app, feature.plugin)? else {
            continue;
        };
        made.retain(|(_, made)| made.id != *id);
        let left = (!made.is_empty()).then(|| serde_json::to_string(&made));
        let left = left
            .transpose()
            .map_err(|_| Error::new(code::FAILED, "a provider could not be written"))?;
        app.execute(
            "UPDATE plugin_legacy SET providers = ?2 WHERE plugin = ?1 AND account = ''",
            params![feature.plugin, left],
        )?;
    }
    Ok(())
}

/// Deletes the feature's own keyring entries, in a build that deletes. Tried
/// again at each start until they are gone, and while there are rows left.
pub(crate) fn clean(app: &Connection, feature: &Feature) -> Result<(), Error> {
    for entry in feature.keys {
        step(|| {
            keys::delete_named(entry)
                .map_err(|why| Error::new(code::KEYRING_UNAVAILABLE, why).retryable())
        })?;
    }
    if read(app, feature.plugin)?.1 == State::Partly {
        return Ok(());
    }
    step(|| -> Result<(), Error> {
        let transaction = app.unchecked_transaction()?;
        write_state(app, feature.plugin, State::Clean)?;
        // Which chats there were, and what was written about them.
        app.execute(
            "UPDATE plugin_legacy SET data = 'null' WHERE plugin = ?1",
            [feature.plugin],
        )?;
        transaction.commit()?;
        Ok(())
    })
}

fn says<const N: usize>(key: &str, args: [(&str, Arg); N]) -> Label {
    Label::Key {
        key: key.to_owned(),
        args: args
            .into_iter()
            .map(|(name, arg)| (name.to_owned(), arg))
            .collect(),
    }
}

/// An address for other computers was closed, and opens.
pub(in crate::plugins) const LEFT_THE_NETWORK: &str = "Its address was {address}, for other computers too, and it was off. It opens for this computer only. Change that on its page if you need it.";

/// What the user is told that comes along, before they allow the plugin. None
/// when nothing does. `at_once`: to allow it is all it takes, also where the
/// feature was off. `messages` and `chats` are what the archives hold.
pub(crate) fn brings(
    feature: &Feature,
    old: &Old,
    at_once: bool,
    providers: &[Provider],
    messages: usize,
    chats: usize,
) -> Vec<Label> {
    let switched: usize = old
        .accounts
        .values()
        .filter_map(|old| old.get(feature.chats?))
        .map(|chats| {
            let mut chats: Vec<_> = (feature.of_chats)(chats)
                .into_iter()
                .filter(|(_, _, value)| *value == Value::Bool(true))
                .map(|(chat, ..)| chat)
                .collect();
            chats.dedup();
            chats.len()
        })
        .sum();
    if old.app.is_null() && switched + messages + chats == 0 {
        return Vec::new();
    }
    let mut says_so = Vec::new();
    if !old.app.is_null() {
        says_so.push(says(
            if (feature.is_on)(&old.app) {
                "{plugin} goes on as you had it, with its settings."
            } else if at_once {
                "{plugin} was off. Once allowed, it is on, with the settings it had."
            } else {
                "{plugin} was off. Once allowed, it does nothing by itself until you turn it on in its settings on this page. They are kept."
            },
            [("plugin", Label::from(feature.name).into())],
        ));
        for (place, setting, _) in feature.app {
            let is_provider = matches!(*setting, "provider" | "rewrite-provider");
            let Some(id) = old.app.pointer(place).and_then(Value::as_str) else {
                continue;
            };
            if !is_provider {
                continue;
            }
            says_so.push(
                match providers.iter().find(|known| known.id.as_str() == id) {
                    Some(provider) => sends_to(provider),
                    None => "The provider it used is no longer in Settings > Providers. Choose another one here.".into(),
                },
            );
        }
        // Without the keyring nothing is said of it, and nothing is moved.
        for (_, goes) in addresses(feature, &old.app, providers).unwrap_or_default() {
            says_so.push(match goes {
                Goes::To(provider) => sends_to(&provider),
                Goes::New(provider) => says(
                    "The API key it kept for {address} becomes the provider {provider} in Settings > Providers, and it sends to that.",
                    [
                        ("address", llm_providers::origin(&provider.endpoint).into()),
                        ("provider", provider.name.into()),
                    ],
                ),
                Goes::Nowhere(address) => says(
                    "It used {address}, which is not in Settings > Providers. Choose a provider for it here.",
                    [("address", llm_providers::origin(&address).into())],
                ),
            });
        }
        // Two of its settings can name one provider.
        let mut said = Vec::new();
        says_so.retain(|line| {
            let new = !said.contains(line);
            if new {
                said.push(line.clone());
            }
            new
        });
        if let Some(door) = feature.door.as_ref().map(|door| (door.of)(&old.app))
            && at_once
            && door.opened().address != door.address
        {
            says_so.push(says(
                LEFT_THE_NETWORK,
                [("address", door.address.to_string().into())],
            ));
        }
        if let Some(door) = feature.door.as_ref().map(|door| (door.of)(&old.app))
            && door.on
            && let Some(port) = door.port
        {
            let at = std::net::SocketAddr::new(door.address, port);
            says_so.push(says(
                "Other programs reach it at {address} as before, with the same token.",
                [("address", at.to_string().into())],
            ));
            if feature.door.as_ref().is_some_and(|door| door.despite_lock) {
                says_so.push("It answers them also while Parlo's app lock is set, as before. You can turn that off in its settings.".into());
            }
            if feature.plugin == super::jobs::PLUGIN {
                says_so.extend(super::jobs::told_pace(&old.app));
            }
        }
        if feature.plugin == calls::PLUGIN && (feature.is_on)(&old.app) {
            says_so.push("It records no call until you read Parlo's notice about recording, which comes next, and turn it on there.".into());
        }
        if old.app["transcription_auto"] == true {
            says_so.push("It transcribes every new voice message by itself.".into());
        }
        if old.app["tone_guard"]["fail_open"] == true {
            says_so.push("It lets go what it could not check.".into());
        }
    }
    let count = |key, count: usize| says(key, [("count", count.to_string().into())]);
    // The rows of the tone guard's chats are scenarios, not switches.
    let (switched, scenarios) = match feature.held {
        true => (switched, chats),
        false => (switched + chats, 0),
    };
    if switched > 0 {
        says_so.push(count("Chats it is switched on in: {count}.", switched));
    }
    if scenarios > 0 {
        says_so.push(count(
            "Chats with a scenario of their own: {count}.",
            scenarios,
        ));
    }
    if messages > 0 {
        says_so.push(count(
            "Messages it already worked on: {count}. None is sent again.",
            messages,
        ));
    }
    says_so.push(if feature.door.is_some() {
        "Chats you locked on the phone do not come along: other programs no longer see them.".into()
    } else {
        "Locked chats are included, as before. You can leave them out below.".into()
    });
    says_so
}

fn sends_to(provider: &Provider) -> Label {
    says(
        "It sends to {provider}, at {address}, as before.",
        [
            ("provider", provider.name.as_str().into()),
            ("address", provider.origin().into()),
        ],
    )
}
