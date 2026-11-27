//! The MCP server inside the window.
//!
//! The window already owns every account's backend and the single-instance
//! lock, so a second process cannot open the session. Instead, while
//! Settings, MCP turns it on, the window serves MCP over Streamable HTTP
//! ([`super::http`]) on the address and port Settings names. [`Host::sync`]
//! starts, moves and stops the listener to match the settings, every frame,
//! without a restart. The window passes every backend event to
//! [`Host::feed`] and the sessions send commands through clones of the
//! backends' senders.
//!
//! What a client may do is what the window's settings allow:
//! `mcp_allow_write` off keeps every client read-only.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Duration;

use tokio::sync::oneshot;

use super::bridge::AccountHandle;
use super::config::{self, Config};
use super::server::Registry;
use super::{http, token};
use crate::backend::Event;
use crate::settings::Settings;

/// The port the endpoint listens on until Settings names another. Not the
/// HTTP API's 8765, so both can run.
pub const DEFAULT_PORT: u16 = 8766;
/// The address it listens on until Settings names another: this computer
/// only.
pub const DEFAULT_ADDRESS: &str = "127.0.0.1";

/// How long a stop waits for the old listener to let its port go, so a
/// new one can take the same port.
const STOP_WAIT: Duration = Duration::from_secs(1);

/// What the settings page says about the server.
#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Off,
    /// Turned on, but the app lock is set: the server cannot show it.
    AppLocked,
    Starting,
    Listening(SocketAddr),
    Failed(String),
}

/// The endpoint's URL for a client on this computer: a wildcard address
/// accepts connections on loopback too.
pub fn endpoint(address: &str, port: u16) -> String {
    let address = address.trim();
    let reach = match address.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) if ip.is_unspecified() => {
            SocketAddr::new(Ipv4Addr::LOCALHOST.into(), port).to_string()
        }
        Ok(IpAddr::V6(ip)) if ip.is_unspecified() => {
            SocketAddr::new(Ipv6Addr::LOCALHOST.into(), port).to_string()
        }
        Ok(ip) => SocketAddr::new(ip, port).to_string(),
        Err(_) => format!("{address}:{port}"),
    };
    format!("http://{reach}{}", http::PATH)
}

/// Whether `address` keeps the server to this computer. Anything else
/// always needs the token.
pub fn is_loopback(address: &str) -> bool {
    address
        .trim()
        .parse::<IpAddr>()
        .is_ok_and(|ip| ip.is_loopback())
}

/// The settings a running listener was started with. Any change restarts it.
#[derive(Clone, Debug, PartialEq)]
struct Wanted {
    address: String,
    port: u16,
    require_token: bool,
    allow_write: bool,
}

impl Wanted {
    fn of(settings: &Settings) -> Self {
        let address = settings.mcp_address.trim().to_owned();
        Self {
            require_token: settings.mcp_require_token || !is_loopback(&address),
            address,
            port: settings.mcp_port,
            allow_write: settings.mcp_allow_write,
        }
    }
}

struct Running {
    wanted: Wanted,
    status: Arc<Mutex<Status>>,
    /// Dropping it stops the server.
    stop: Option<oneshot::Sender<()>>,
    /// Closed once the listener's thread has let the port go.
    stopped: std::sync::mpsc::Receiver<()>,
}

impl Drop for Running {
    fn drop(&mut self) {
        drop(self.stop.take());
        let _ = self.stopped.recv_timeout(STOP_WAIT);
    }
}

/// The server as the window runs it.
#[derive(Default)]
pub struct Host {
    /// The accounts while the server is on; empty while it is off, so
    /// nothing is mirrored for nobody.
    registry: Registry,
    ids: Vec<String>,
    active: Arc<Mutex<String>>,
    /// The token in use, once the server has read it from the keyring.
    token: Arc<RwLock<Option<String>>>,
    running: Option<Running>,
    /// Why the server is not running although turned on, with the settings
    /// that failed, so they are not tried again every frame.
    failed: Option<(Wanted, Status)>,
    /// Parlo's own folders, which a file send never reads from.
    private_dirs: Vec<PathBuf>,
}

impl Host {
    pub fn new(private_dirs: Vec<PathBuf>) -> Self {
        Self {
            private_dirs,
            ..Self::default()
        }
    }

    /// Matches the server to the settings and the window's accounts. Cheap
    /// when nothing changed, so the window calls it every frame. `waker`
    /// redraws the settings page when the server's status changes.
    pub fn sync(
        &mut self,
        settings: &Settings,
        accounts: &[crate::account::Account],
        active: &str,
        waker: &crate::backend::Waker,
    ) {
        if !settings.mcp_server {
            self.stop();
            self.failed = None;
            return;
        }
        let wanted = Wanted::of(settings);
        if settings.app_lock_hash.is_some() {
            self.stop();
            self.failed = Some((wanted, Status::AppLocked));
            return;
        }
        // Only the demo's backends are offline. Its data is made up, and the
        // keyring and the port are the real ones: it never starts the server.
        if accounts.iter().any(|account| account.backend.is_offline()) {
            self.stop();
            self.failed = Some((
                wanted,
                Status::Failed("the demo never starts the MCP server".to_owned()),
            ));
            return;
        }
        // The lock was removed: try again.
        if matches!(self.failed, Some((_, Status::AppLocked))) {
            self.failed = None;
        }
        self.set_active(active);
        self.sync_accounts(accounts);
        if self
            .running
            .as_ref()
            .is_some_and(|running| running.wanted == wanted)
            || self
                .failed
                .as_ref()
                .is_some_and(|(failed, _)| *failed == wanted)
        {
            return;
        }
        self.running = None;
        self.failed = None;
        self.start(wanted, waker.clone());
    }

    /// Keeps a handle per account, made from what the window already knows
    /// of it, since the events that told it went by before the server ran.
    fn sync_accounts(&mut self, accounts: &[crate::account::Account]) {
        let same = self.ids.len() == accounts.len()
            && self
                .ids
                .iter()
                .zip(accounts)
                .all(|(id, account)| id == account.id.as_str());
        if same {
            return;
        }
        let timeout = Config::default().timeout;
        let mut registry = self
            .registry
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        registry.retain(|id, _| accounts.iter().any(|account| account.id.as_str() == id));
        for account in accounts {
            let id = account.id.as_str();
            if registry.contains_key(id) {
                continue;
            }
            let handle = AccountHandle::shared(id, account.backend.command_sender(), timeout);
            handle.feed(&Event::Link(account.link.clone()));
            if let Some(me) = &account.me {
                handle.feed(&Event::Me {
                    id: me.clone(),
                    lid: account.me_lid.clone(),
                    name: account.me_name.clone(),
                    about: account.me_about.clone(),
                });
            }
            if !account.contacts.is_empty() {
                handle.feed(&Event::Contacts(
                    account.contacts.values().cloned().collect(),
                ));
            }
            // An empty list may be one not loaded yet: wait for the event.
            if !account.chats.is_empty() {
                handle.feed(&Event::Chats(account.chats.clone()));
            }
            registry.insert(id.to_owned(), Arc::new(handle));
        }
        self.ids = accounts
            .iter()
            .map(|account| account.id.as_str().to_owned())
            .collect();
    }

    /// Stops the listener, ending every session, and forgets the accounts.
    fn stop(&mut self) {
        self.running = None;
        self.ids.clear();
        self.registry
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    /// Passes the window's account `id` one of its backend's events.
    pub fn feed(&self, id: &str, event: &Event) {
        let handle = self
            .registry
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(id)
            .cloned();
        if let Some(handle) = handle {
            handle.feed(event);
        }
    }

    /// The account on screen, which answers when a client names none.
    fn set_active(&self, id: &str) {
        let mut active = self.active.lock().unwrap_or_else(PoisonError::into_inner);
        if *active != id {
            *active = id.to_owned();
        }
    }

    pub fn status(&self) -> Status {
        match (&self.running, &self.failed) {
            (Some(running), _) => running
                .status
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
            (None, Some((_, status))) => status.clone(),
            (None, None) => Status::Off,
        }
    }

    /// The token clients must send, while a server that needs one runs.
    pub fn token(&self) -> Option<String> {
        if !self.running.as_ref()?.wanted.require_token {
            return None;
        }
        self.token
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Replaces the token in the keyring, off the window's thread. The old
    /// one stops working at once. Only once the server has read its token,
    /// so that read cannot overwrite the new one.
    pub fn regenerate_token(&self) {
        if self.token().is_none() {
            return;
        }
        let token = Arc::clone(&self.token);
        let spawned = std::thread::Builder::new()
            .name("zapfast-mcp-token".into())
            .spawn(move || {
                let _turn = token::TURN.lock().unwrap_or_else(PoisonError::into_inner);
                match token::regenerate() {
                    Ok(new) => *token.write().unwrap_or_else(PoisonError::into_inner) = Some(new),
                    Err(error) => log::warn!("could not replace the MCP token: {error:#}"),
                }
            });
        if let Err(error) = spawned {
            log::warn!("could not replace the MCP token: {error}");
        }
    }

    fn start(&mut self, wanted: Wanted, waker: crate::backend::Waker) {
        let fail = |wanted: Wanted, error: String| Some((wanted, Status::Failed(error)));
        let address = match wanted.address.parse::<IpAddr>() {
            Ok(ip) => SocketAddr::new(ip, wanted.port),
            Err(_) => {
                self.failed = fail(wanted, "the address is not an IP address".to_owned());
                return;
            }
        };
        let listener = std::net::TcpListener::bind(address).and_then(|listener| {
            listener.set_nonblocking(true)?;
            Ok(listener)
        });
        let listener = match listener {
            Ok(listener) => listener,
            Err(error) => {
                log::warn!("the MCP server could not listen on {address}: {error}");
                self.failed = fail(wanted, error.to_string());
                return;
            }
        };
        // Each start reads the token again; until then there is none to show.
        *self.token.write().unwrap_or_else(PoisonError::into_inner) = None;
        let options = http::Options {
            registry: Arc::clone(&self.registry),
            active: Arc::clone(&self.active),
            config: Arc::new(session_config(wanted.allow_write)),
            private_dirs: self.private_dirs.clone(),
            require_token: wanted.require_token,
            token: Arc::clone(&self.token),
            bound: address,
        };
        let status = Arc::new(Mutex::new(Status::Starting));
        let (stop, stop_received) = oneshot::channel();
        let (stopped_sender, stopped) = std::sync::mpsc::channel::<()>();
        let thread_status = Arc::clone(&status);
        let require_token = wanted.require_token;
        let spawned = std::thread::Builder::new()
            .name("zapfast-mcp-http".into())
            .spawn(move || {
                // Dropped last, once the listener is gone.
                let _stopped = stopped_sender;
                let set = |value| {
                    *thread_status.lock().unwrap_or_else(PoisonError::into_inner) = value;
                    waker.wake();
                };
                let runtime = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime,
                    Err(error) => return set(Status::Failed(error.to_string())),
                };
                if require_token {
                    let _turn = token::TURN.lock().unwrap_or_else(PoisonError::into_inner);
                    match token::load_or_create() {
                        Ok(token) => {
                            *options
                                .token
                                .write()
                                .unwrap_or_else(PoisonError::into_inner) = Some(token)
                        }
                        Err(error) => {
                            log::warn!("the MCP server has no token: {error:#}");
                            return set(Status::Failed(format!("{error:#}")));
                        }
                    }
                }
                set(Status::Listening(address));
                log::info!("the MCP server listens on {address}");
                if let Err(error) = runtime.block_on(http::serve(listener, options, stop_received))
                {
                    log::warn!("the MCP server stopped: {error}");
                    return set(Status::Failed(error.to_string()));
                }
                log::info!("the MCP server stopped");
            });
        match spawned {
            Ok(_) => {
                self.running = Some(Running {
                    wanted,
                    status,
                    stop: Some(stop),
                    stopped,
                });
            }
            Err(error) => self.failed = fail(wanted, error.to_string()),
        }
    }
}

/// What a session may do: writing as the window's setting says, and the
/// narrower switches (sending files, their folders) from the window's own
/// environment, as for `zapfast --mcp`.
fn session_config(allow_write: bool) -> Config {
    Config::from_lookup(&|name| {
        if name == config::ALLOW_WRITE {
            Some(allow_write.to_string())
        } else {
            std::env::var(name).ok()
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::config::Capability;

    fn on() -> Settings {
        Settings {
            mcp_server: true,
            mcp_require_token: false,
            ..Default::default()
        }
    }

    #[test]
    fn the_url_names_a_reachable_address() {
        assert_eq!(endpoint("127.0.0.1", 8766), "http://127.0.0.1:8766/mcp");
        assert_eq!(endpoint(" 0.0.0.0 ", 9000), "http://127.0.0.1:9000/mcp");
        assert_eq!(endpoint("::", 9000), "http://[::1]:9000/mcp");
        assert_eq!(endpoint("192.168.1.5", 9000), "http://192.168.1.5:9000/mcp");
    }

    #[test]
    fn an_address_off_this_computer_always_needs_the_token() {
        let mut settings = on();
        assert!(!Wanted::of(&settings).require_token);
        settings.mcp_address = "0.0.0.0".into();
        assert!(Wanted::of(&settings).require_token);
        settings.mcp_address = "::1".into();
        assert!(!Wanted::of(&settings).require_token);
        assert!(is_loopback("127.0.0.1") && !is_loopback("localhost"));
    }

    #[test]
    fn writing_follows_the_windows_setting() {
        assert!(!session_config(false).permissions.allows(Capability::Send));
        assert!(session_config(true).permissions.allows(Capability::Send));
    }

    #[test]
    fn turning_it_on_and_off_and_moving_it_needs_no_restart() {
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = free.local_addr().unwrap().port();
        drop(free);
        let mut host = Host::default();
        let waker = crate::backend::Waker::default();
        let mut settings = Settings {
            mcp_port: port,
            ..on()
        };
        host.sync(&settings, &[], "1", &waker);
        let started = std::time::Instant::now();
        while host.status() == Status::Starting {
            assert!(started.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            host.status(),
            Status::Listening(([127, 0, 0, 1], port).into())
        );
        assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_ok());
        // The token is off on loopback, so nothing touched the keyring.
        assert_eq!(host.token(), None);

        // Another port: the old one is let go, the new one taken.
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let moved = free.local_addr().unwrap().port();
        drop(free);
        settings.mcp_port = moved;
        host.sync(&settings, &[], "1", &waker);
        assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_err());
        assert!(std::net::TcpStream::connect(("127.0.0.1", moved)).is_ok());

        settings.mcp_server = false;
        host.sync(&settings, &[], "1", &waker);
        assert_eq!(host.status(), Status::Off);
        assert!(std::net::TcpStream::connect(("127.0.0.1", moved)).is_err());
    }

    #[test]
    fn a_taken_port_or_a_name_fails_once_and_says_why() {
        let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut host = Host::default();
        let waker = crate::backend::Waker::default();
        let mut settings = Settings {
            mcp_port: taken.local_addr().unwrap().port(),
            ..on()
        };
        host.sync(&settings, &[], "1", &waker);
        assert!(matches!(host.status(), Status::Failed(_)));
        assert!(host.running.is_none());
        settings.mcp_address = "localhost".into();
        host.sync(&settings, &[], "1", &waker);
        assert_eq!(
            host.status(),
            Status::Failed("the address is not an IP address".into())
        );
        settings.mcp_server = false;
        host.sync(&settings, &[], "1", &waker);
        assert_eq!(host.status(), Status::Off);
    }

    #[test]
    fn the_app_lock_keeps_it_off() {
        let mut host = Host::default();
        let settings = Settings {
            app_lock_hash: Some("hash".into()),
            ..on()
        };
        host.sync(&settings, &[], "1", &crate::backend::Waker::default());
        assert_eq!(host.status(), Status::AppLocked);
        assert!(host.running.is_none());
    }

    #[test]
    fn the_demo_never_listens_or_touches_the_keyring() {
        let root = tempfile::tempdir().unwrap();
        let settings = Settings {
            mcp_server: true,
            ..Default::default()
        };
        let (app, _events) =
            crate::app::App::headless(crate::paths::AppDirs::under(root.path()), settings);
        let mut host = Host::default();
        host.sync(
            &app.settings,
            &app.accounts,
            "1",
            &crate::backend::Waker::default(),
        );
        assert!(matches!(host.status(), Status::Failed(_)));
        assert!(host.running.is_none());
    }
}
