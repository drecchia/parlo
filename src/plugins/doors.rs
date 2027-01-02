//! Where other programs ask plugins something: an address, or a command.
//!
//! The host keeps the door. It decides who gets in, by the token, the `Host` and
//! the `Origin` of a request, and a plugin sees only what passed, without the
//! token. A listener is open while its plugin is on, which is the user's to say,
//! and what is saved here is under names no plugin can write.
//!
//! What is asked is given to the plugin once. When whoever asked goes, or is
//! answered, the delivery is over: what its handler still asks the host for
//! fails, and what it sent for them that did not leave yet is taken back.

pub mod headless;
pub mod run;
mod seats;
pub mod server;

use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex, Weak};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use zeroize::Zeroizing;

use super::engine::{Allowed, Kind, Reply};
use super::exits::secrets::Entry;
use super::host::files::Files;
use super::host::{Gap, Live, Shared, gate, lock, read};
use super::manifest::doors::Listener;
use super::runtime::Flow;
use super::types::{Error, code};

/// What the user set for a listener.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct Config {
    /// It opens when the user turns the plugin on, or opens it by itself. In a
    /// Parlo of before this was a switch of its own.
    pub on: bool,
    pub address: IpAddr,
    /// The manifest's without one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// The user does without the token. It counts only where the manifest and
    /// the address allow it, see [`Self::is_waived`].
    pub without_token: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            on: false,
            address: Ipv4Addr::LOCALHOST.into(),
            port: None,
            without_token: false,
        }
    }
}

impl Config {
    /// What is saved of a listener, closed without that; none when it is
    /// damaged.
    pub fn read(value: Option<&Value>) -> Option<Self> {
        let Some(value) = value else {
            return Some(Self::default());
        };
        Self::deserialize(value).ok()
    }

    pub fn saved(&self) -> Value {
        serde_json::to_value(self).unwrap_or_default()
    }

    /// As it is once it opens. One that was closed never begins with the
    /// network: nobody has reached it there, and the user may not remember.
    pub fn opened(&self) -> Self {
        let mut open = Self {
            on: true,
            ..self.clone()
        };
        if !self.on && !self.address.is_loopback() {
            open.address = Ipv4Addr::LOCALHOST.into();
        }
        open
    }

    pub fn bound(&self, listener: &Listener) -> SocketAddr {
        SocketAddr::new(self.address, self.port.unwrap_or(listener.port))
    }

    /// For this computer only.
    pub fn is_waived(&self, listener: &Listener) -> bool {
        self.without_token && listener.waivable && self.address.is_loopback()
    }
}

/// What holds for all the doors of a plugin.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "kebab-case")]
pub struct Rules {
    /// They stay open while an app lock is set.
    pub despite_lock: bool,
}

/// No setting of a manifest can have such a name.
pub(super) const RULES: &str = "@doors";

/// The user turned the plugin on while it has not taken over yet what the
/// feature before it had: what comes with that opens.
pub(super) const OPENS: &str = "@opens";

pub(super) fn key_of(listener: &str) -> String {
    format!("@listener/{listener}")
}

/// Where the token of a listener is in the keyring.
fn token_of(plugin: &str, listener: &str) -> Entry {
    Entry::of_setting(plugin, &format!("@listener-{listener}"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// Another program has the port.
    Taken,
    /// The computer has no such address, or does not let Parlo use it.
    Address,
    /// No token could be read or saved.
    Keyring,
}

/// How a listener stands, for its page.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Starting,
    Listening(SocketAddr),
    Failed(Fault),
    Closed(Closed),
}

/// Why a listener of a plugin that runs is closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Closed {
    /// It was when the plugin was on with a switch beside each listener.
    AsBefore,
    /// What is saved of it does not read.
    Damaged,
    /// The settings could not be read.
    Unread,
    /// What the feature before the plugin had is not taken over yet.
    NotTakenOver,
}

struct Open {
    at: SocketAddr,
    gate: Arc<server::Gate>,
    _listening: server::Listening,
}

/// A delivery somebody outside waits for.
struct Serving {
    plugin: String,
    input: Option<Flow>,
    output: Option<tokio::sync::mpsc::Sender<Vec<u8>>>,
}

#[derive(Default)]
pub struct Doors {
    kept_shut: std::sync::atomic::AtomicBool,
    /// By plugin and listener.
    open: Mutex<BTreeMap<(String, String), Open>>,
    states: Mutex<BTreeMap<(String, String), State>>,
    serving: Mutex<HashMap<String, Serving>>,
}

/// One that is being answered. Dropped, whoever asked is not there any more, or
/// has the answer.
pub struct Asked {
    shared: Weak<Shared>,
    plugin: String,
    id: String,
}

impl Drop for Asked {
    fn drop(&mut self) {
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        // In this order: nothing new is asked in its name, and then what was is
        // taken back.
        shared.engine().leave(&self.plugin, &self.id);
        let gone = lock(&shared.doors.serving).remove(&self.id);
        drop(gone);
        for link in read(&shared.links).values() {
            link.send(gate::Op::CauseOver {
                plugin: self.plugin.clone(),
                cause: self.id.clone(),
            });
        }
    }
}

type Answered = tokio::sync::oneshot::Receiver<Result<String, Error>>;

impl Shared {
    /// What is saved of a listener, or why nobody can say.
    pub(crate) fn door_config(&self, plugin: &str, listener: &str) -> Result<Config, Closed> {
        let at = (plugin.to_owned(), key_of(listener));
        match self.gap_at(&at) {
            Some(Gap::Lost) => return Err(Closed::Unread),
            Some(Gap::Damaged) => return Err(Closed::Damaged),
            None => {}
        }
        let saved = read(&self.saved);
        let config = saved.get(&at);
        let opens = || saved.contains_key(&(plugin.to_owned(), OPENS.to_owned()));
        if config.is_none() && (opens() || self.is_unsure(plugin)) {
            return Err(Closed::NotTakenOver);
        }
        Config::read(config).ok_or(Closed::Damaged)
    }

    /// The user opens an address that was left closed.
    pub(crate) fn open_door_again(&self, plugin: &str, listener: &str) {
        let (plugin, listener) = (plugin.to_owned(), listener.to_owned());
        self.files()
            .run(move |files| files.open_again(&plugin, &listener));
    }

    pub(crate) fn door_rules(&self, plugin: &str) -> Rules {
        let at = (plugin.to_owned(), RULES.to_owned());
        let saved = read(&self.saved);
        let read = saved
            .get(&at)
            .and_then(|value| Rules::deserialize(value).ok());
        read.unwrap_or_default()
    }

    pub(crate) fn door_state(&self, plugin: &str, listener: &str) -> State {
        let at = (plugin.to_owned(), listener.to_owned());
        lock(&self.doors.states)
            .get(&at)
            .cloned()
            .unwrap_or_default()
    }

    /// As if it had been opened, without a port that is.
    #[cfg(any(test, feature = "demo"))]
    pub(super) fn door_for_demo(&self, plugin: &str, listener: &Listener, fault: Option<Fault>) {
        let config = Config::default().opened();
        let state = match fault {
            Some(fault) => State::Failed(fault),
            None => State::Listening(config.bound(listener)),
        };
        let value = config.saved();
        self.save_for_demo(plugin, &key_of(&listener.id), value);
        lock(&self.doors.states).insert((plugin.to_owned(), listener.id.clone()), state);
    }

    /// The token of a listener that is open, for its Copy.
    pub(crate) fn door_token(&self, plugin: &str, listener: &str) -> Option<Zeroizing<String>> {
        let at = (plugin.to_owned(), listener.to_owned());
        lock(&self.doors.open).get(&at)?.gate.token()
    }

    /// The user changed it on the plugin's page.
    pub(crate) fn set_door(&self, plugin: &str, listener: &str, config: Config) {
        // It would take the place of what nobody has seen, closed or open.
        if self.door_config(plugin, listener).is_err() {
            return;
        }
        let (plugin, key) = (plugin.to_owned(), key_of(listener));
        let at = (plugin.clone(), listener.to_owned());
        if config.on {
            lock(&self.doors.states).insert(at, State::Starting);
        }
        self.files().run(move |files| {
            files.set_setting(&plugin, &key, config.saved());
            files.settle_doors();
        });
    }

    pub(crate) fn set_door_rules(&self, plugin: &str, rules: Rules) {
        let plugin = plugin.to_owned();
        self.files().run(move |files| {
            let value = serde_json::to_value(rules).unwrap_or_default();
            files.set_setting(&plugin, RULES, value);
        });
    }

    /// The user wants another token; who has the old one is let in no more.
    pub(crate) fn renew_door_token(&self, plugin: &str, listener: &str) {
        let (plugin, listener) = (plugin.to_owned(), listener.to_owned());
        self.files()
            .run(move |files| files.renew_token(&plugin, &listener));
    }

    /// Whether what other programs ask is turned away because of the app lock.
    pub(super) fn is_shut(&self, plugin: &str) -> bool {
        self.lock_set.load(std::sync::atomic::Ordering::Relaxed)
            && !self.door_rules(plugin).despite_lock
    }

    /// The window has an app lock, closed or not.
    pub(crate) fn set_lock_set(&self, set: bool) {
        self.lock_set
            .store(set, std::sync::atomic::Ordering::Relaxed);
    }

    /// Gives a plugin what somebody outside asks. They wait for the answer, and
    /// keep [`Asked`] as long.
    pub(super) fn ask(
        self: &Arc<Self>,
        live: &Arc<Live>,
        kind: Kind,
        payload: Value,
        input: Flow,
        output: Option<tokio::sync::mpsc::Sender<Vec<u8>>>,
    ) -> Result<(Asked, Answered), Error> {
        let (shared, id) = (Arc::downgrade(self), live.id.clone());
        let allowed: Allowed = Arc::new(move || {
            shared
                .upgrade()
                .is_some_and(|shared| shared.live(&id).is_some() && !shared.is_shut(&id))
        });
        let (answer, answered) = tokio::sync::oneshot::channel();
        let reply = Reply::once(move |said| drop(answer.send(said)));
        // The handler asks for its input the moment it has the delivery.
        let mut serving = lock(&self.doors.serving);
        let id = self
            .engine()
            .serve(&live.id, kind, payload, allowed, reply)
            .ok_or_else(unavailable)?;
        serving.insert(
            id.clone(),
            Serving {
                plugin: live.id.clone(),
                input: Some(input),
                output,
            },
        );
        drop(serving);
        let asked = Asked {
            shared: Arc::downgrade(self),
            plugin: live.id.clone(),
            id,
        };
        Ok((asked, answered))
    }

    /// Whether somebody still waits for the answer of this delivery.
    pub(super) fn is_awaited(&self, plugin: &str, cause: &str) -> bool {
        lock(&self.doors.serving)
            .get(cause)
            .is_some_and(|serving| serving.plugin == plugin)
    }

    /// The body of what is asked, or standard input. Once.
    pub(super) fn take_input(&self, plugin: &str, cause: &str) -> Result<Flow, Error> {
        let mut serving = lock(&self.doors.serving);
        let serving = serving
            .get_mut(cause)
            .filter(|serving| serving.plugin == plugin)
            .ok_or_else(over)?;
        serving.input.take().ok_or_else(taken)
    }

    /// Where what the command writes goes. Once.
    pub(super) fn take_output(
        &self,
        plugin: &str,
        cause: &str,
    ) -> Result<tokio::sync::mpsc::Sender<Vec<u8>>, Error> {
        let mut serving = lock(&self.doors.serving);
        let serving = serving
            .get_mut(cause)
            .filter(|serving| serving.plugin == plugin)
            .ok_or_else(over)?;
        serving.output.take().ok_or_else(taken)
    }

    /// This Parlo only runs a command of this plugin: no listener opens, and
    /// beside it only the plugins that own hooks run. Before the list of plugins
    /// is read.
    pub(crate) fn only_run(&self, plugin: &str) {
        let _ = self.command.set(plugin.to_owned());
        self.keep_doors_shut(true);
    }

    /// Whether no listener opens, whatever plugins are on.
    pub(super) fn keep_doors_shut(&self, shut: bool) {
        self.doors
            .kept_shut
            .store(shut, std::sync::atomic::Ordering::Relaxed);
    }

    /// Lets nobody in any more.
    pub(super) fn shut_doors(&self) {
        let open = std::mem::take(&mut *lock(&self.doors.open));
        drop(open);
    }
}

fn unavailable() -> Error {
    Error::new(code::UNAVAILABLE, "the plugin does not answer")
}

fn over() -> Error {
    Error::new(code::CANCELLED, "nobody waits for this any more")
}

fn taken() -> Error {
    Error::new(
        code::INVALID_PARAMS,
        "there is one stream of these, taken already",
    )
}

impl Files {
    /// Opens the listeners of the plugins that run, and closes the others.
    /// Blocks on the keyring.
    pub(crate) fn settle_doors(&mut self) {
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        let relaxed = std::sync::atomic::Ordering::Relaxed;
        let closing = shared.closing.load(relaxed) || shared.doors.kept_shut.load(relaxed);
        if !closing {
            // The keyring may be open by now.
            self.adopt_the_rest();
        }
        let mut wanted = Vec::new();
        let mut states = BTreeMap::new();
        for live in shared.all_live() {
            if closing || shared.engine().status(&live.id).is_none() {
                continue;
            }
            for listener in &live.manifest.listeners {
                let at = (live.id.clone(), listener.id.clone());
                if self.is_unadopted(&live.id) {
                    // Nor is it known whether it was open.
                    states.insert(at, State::Failed(Fault::Keyring));
                    continue;
                }
                match shared.door_config(&live.id, &listener.id) {
                    Ok(config) if config.on => {
                        wanted.push((Arc::clone(&live), listener.clone(), config));
                    }
                    Ok(_) => drop(states.insert(at, State::Closed(Closed::AsBefore))),
                    Err(why) => {
                        // One that is open stays as it was read before.
                        let open = lock(&shared.doors.open)
                            .get(&at)
                            .map(|open| open.gate.bound());
                        let state = open.filter(|_| why == Closed::Unread);
                        let state = state.map_or(State::Closed(why), State::Listening);
                        states.insert(at, state);
                    }
                }
            }
        }
        let keep = |at: &(String, String), open: &mut Open| {
            let (plugin, id) = at;
            matches!(states.get(at), Some(State::Listening(_)))
                || wanted.iter().any(|(live, listener, config)| {
                    live.id == *plugin
                        && listener.id == *id
                        && open.at == config.bound(listener)
                        && open.gate.fits(listener, config.is_waived(listener))
                })
        };
        // Before the new ones, which may want the same port.
        lock(&shared.doors.open).retain(keep);
        for (live, listener, config) in wanted {
            let at = (live.id.clone(), listener.id.clone());
            let opened = lock(&shared.doors.open)
                .get(&at)
                .map(|open| open.gate.bound());
            let state = match opened {
                Some(bound) => State::Listening(bound),
                None => match self.open_door(&shared, &live.id, listener, &config) {
                    Ok(bound) => State::Listening(bound),
                    Err(fault) => State::Failed(fault),
                },
            };
            states.insert(at, state);
        }
        *lock(&shared.doors.states) = states;
        shared.waker.wake();
    }

    fn open_again(&mut self, plugin: &str, listener: &str) {
        let Some(store) = self.store() else { return };
        match store.open_listener(plugin, listener) {
            Ok(()) => self.opened(),
            Err(why) => self.refused(&why),
        }
        self.settle_doors();
    }

    fn open_door(
        &mut self,
        shared: &Arc<Shared>,
        plugin: &str,
        listener: Listener,
        config: &Config,
    ) -> Result<SocketAddr, Fault> {
        if self.is_unadopted(plugin) {
            // Its old token is still there: a new one would lock out who has it.
            return Err(Fault::Keyring);
        }
        let waived = config.is_waived(&listener);
        let entry = token_of(plugin, &listener.id);
        let token = match waived {
            true => None,
            false => Some(self.token(&entry, false).ok_or(Fault::Keyring)?),
        };
        let at = config.bound(&listener);
        let key = (plugin.to_owned(), listener.id.clone());
        let bind = |at| {
            std::net::TcpListener::bind(at).map_err(|error| {
                // Neither the address nor the port: the page says them.
                log::warn!("a plugin's listener could not start: {:?}", error.kind());
                match error.kind() {
                    std::io::ErrorKind::AddrInUse => Fault::Taken,
                    _ => Fault::Address,
                }
            })
        };
        let mut sockets = vec![bind(at)?];
        let bound = sockets[0].local_addr().map_err(|_| Fault::Address)?;
        if cfg!(windows) && at.ip().is_unspecified() {
            // Windows gives this computer's own address to whoever asks for it by
            // name, and with it what the programs here send, tokens too.
            let own: IpAddr = match at.ip() {
                IpAddr::V4(_) => std::net::Ipv4Addr::LOCALHOST.into(),
                IpAddr::V6(_) => std::net::Ipv6Addr::LOCALHOST.into(),
            };
            sockets.push(bind(SocketAddr::new(own, bound.port()))?);
        }
        let gate = server::Gate::new(shared, plugin, listener, bound, token);
        let gate = Arc::new(gate);
        let listening = server::open(sockets, Arc::clone(&gate)).ok_or(Fault::Address)?;
        let open = Open {
            at,
            gate,
            _listening: listening,
        };
        lock(&shared.doors.open).insert(key, open);
        Ok(bound)
    }

    /// The saved token, or a new one that is saved now.
    fn token(&mut self, entry: &Entry, new: bool) -> Option<Zeroizing<String>> {
        let shared = self.shared.upgrade()?;
        let keyring = shared.keyring();
        if !new {
            match super::exits::secrets::kept(&*keyring, entry) {
                Ok(Some(token)) if is_token(&token) => return Some(token),
                Ok(_) => {}
                // It may be there: writing would lock everybody out.
                Err(_) => return None,
            }
        }
        let token = new_token()?;
        let app = self.writable().ok()?;
        super::exits::secrets::bring(app, &*keyring, entry, &token).ok()?;
        Some(token)
    }

    fn renew_token(&mut self, plugin: &str, listener: &str) {
        let Some(shared) = self.shared.upgrade() else {
            return;
        };
        let Some(token) = self.token(&token_of(plugin, listener), true) else {
            shared.tell(super::host::News::Notice {
                source: "The new token could not be saved in the system's keyring. The old one stays.",
                args: Vec::new(),
                bad: true,
            });
            return;
        };
        let at = (plugin.to_owned(), listener.to_owned());
        if let Some(open) = lock(&shared.doors.open).get(&at) {
            open.gate.set_token(token);
        }
        shared.waker.wake();
    }

    /// The token a feature had before it was a plugin, unless there is one.
    pub(in crate::plugins) fn bring_token(
        &mut self,
        plugin: &str,
        listener: &str,
        token: &str,
    ) -> Result<(), &'static str> {
        let shared = self
            .shared
            .upgrade()
            .ok_or(super::exits::secrets::SAVE_FAILED)?;
        let entry = token_of(plugin, listener);
        let keyring = shared.keyring();
        match super::exits::secrets::kept(&*keyring, &entry) {
            Ok(None) if is_token(token) => {
                let app = self.writable();
                let app = app.map_err(|_| super::exits::secrets::SAVE_FAILED)?;
                super::exits::secrets::bring(app, &*keyring, &entry, token)
            }
            Ok(_) => Ok(()),
            Err(_) => Err(super::exits::secrets::SAVE_FAILED),
        }
    }
}

/// What a header can carry, and nobody guesses.
fn is_token(token: &str) -> bool {
    (32..=512).contains(&token.len()) && token.bytes().all(|byte| byte.is_ascii_graphic())
}

fn new_token() -> Option<Zeroizing<String>> {
    super::exits::random::<32>().ok().map(Zeroizing::new)
}
