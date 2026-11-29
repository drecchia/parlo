//! The local HTTP API: other programs send messages through the linked
//! accounts. It stays off until Settings turns it on, listens on 127.0.0.1
//! unless Settings names another address, and every route except
//! `/v1/health` and `/swagger.json` needs the bearer token kept in the OS
//! keyring (`http_api/token.rs`).
//!
//! The window owns the accounts, so the server runs here, on a thread and
//! runtime of its own, and reaches each account's worker through a clone of
//! its command sender. Each worker keeps its queue in its own archive and
//! sends one message at a time (`backend/worker/http_queue.rs`). Nothing
//! paces the sends yet: see `docs/HTTP_API.md`.

mod multipart;
mod server;
mod token;

use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc::UnboundedSender, oneshot};

use crate::backend::Command;
use crate::model::{ChatId, Message};

/// The port the API listens on until Settings names another.
pub const DEFAULT_PORT: u16 = 8765;
/// The address it listens on until Settings names another: this computer
/// only. Any other address puts the token and the messages on the network
/// in the clear, since the API speaks plain HTTP.
pub const DEFAULT_ADDRESS: &str = "127.0.0.1";
/// Messages waiting or sending per account before `POST /v1/messages`
/// answers 429.
pub const DEFAULT_QUEUE_LIMIT: u32 = 500;
/// Bytes of uploaded files an account keeps waiting to send at once.
pub const UPLOAD_BUDGET: u64 = 1024 * 1024 * 1024;

/// A new job id: 16 random bytes in hex.
pub fn new_job_id() -> std::io::Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(std::io::Error::other)?;
    Ok(token::hex(&bytes))
}

/// What a queued message is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Text,
    Image,
    Video,
    /// An audio file, sent as one.
    Audio,
    /// A voice message (push to talk), from an OGG/Opus file.
    Voice,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Image => "image",
            Self::Video => "video",
            Self::Audio => "audio",
            Self::Voice => "voice",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "text" => Self::Text,
            "image" => Self::Image,
            "video" => Self::Video,
            "audio" => Self::Audio,
            "voice" => Self::Voice,
            _ => return None,
        })
    }
}

/// Where a queued message stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    /// Waiting its turn, a connection, or a retry.
    Queued,
    /// Handed to WhatsApp; it can no longer be cancelled.
    Sending,
    Sent,
    Failed,
    Cancelled,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Sending => "sending",
            Self::Sent => "sent",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "queued" => Self::Queued,
            "sending" => Self::Sending,
            "sent" => Self::Sent,
            "failed" => Self::Failed,
            "cancelled" => Self::Cancelled,
            _ => return None,
        })
    }

    pub fn is_final(self) -> bool {
        matches!(self, Self::Sent | Self::Failed | Self::Cancelled)
    }
}

/// An uploaded file.
pub struct Upload {
    pub name: String,
    pub mime: String,
    pub bytes: Vec<u8>,
}

/// A message a client asked to send, checked for shape but not yet for its
/// destination or file type, which the account's worker knows.
pub struct NewMessage {
    /// A WhatsApp JID or a phone number in E.164.
    pub to: String,
    pub kind: Kind,
    /// The text of a text message, or a photo's or video's caption.
    pub text: Option<String>,
    pub file: Option<Upload>,
    pub idempotency_key: Option<String>,
}

/// A queued message as the API shows it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Job {
    pub id: String,
    /// The chat, canonical.
    pub to: ChatId,
    #[serde(rename = "type")]
    pub kind: Kind,
    pub state: State,
    pub attempts: u32,
    /// The WhatsApp message id, once there is one.
    pub message_id: Option<String>,
    pub error: Option<String>,
    /// Milliseconds since the Unix epoch.
    pub created_at: i64,
    pub updated_at: i64,
    /// When a retry after a temporary failure may start.
    pub retry_at: Option<i64>,
}

/// Why a message was not queued.
#[derive(Clone, Debug, PartialEq)]
pub enum Refused {
    Invalid(String),
    QueueFull,
    /// The files waiting to send already take [`UPLOAD_BUDGET`].
    UploadsFull,
    /// The archive or the disk failed.
    Storage,
}

/// Why a message was not cancelled.
#[derive(Clone, Debug, PartialEq)]
pub enum NotCancelled {
    NotFound,
    /// It is sending or finished.
    TooLate(Box<Job>),
    Storage,
}

/// The account's archive failed, so the answer is unknown.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StorageFailed;

/// One account's queue.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct QueueInfo {
    pub queued: usize,
    pub sending: usize,
    pub connected: bool,
}

/// The API's requests to an account's worker, and the worker's own notes
/// to itself about a send in flight.
pub enum Request {
    Enqueue {
        message: NewMessage,
        limit: usize,
        reply: oneshot::Sender<Result<Job, Refused>>,
    },
    Status {
        id: String,
        reply: oneshot::Sender<Result<Option<Job>, StorageFailed>>,
    },
    Cancel {
        id: String,
        reply: oneshot::Sender<Result<Job, NotCancelled>>,
    },
    Queue {
        reply: oneshot::Sender<Result<QueueInfo, StorageFailed>>,
    },
    /// A file was uploaded and its message built.
    Prepared {
        job: String,
        chat: ChatId,
        row: Box<Message>,
        raw: Vec<u8>,
    },
    /// The file could not be read, converted or uploaded.
    NotPrepared { job: String, error: String },
}

/// Names the request and its job only: message text, files and numbers
/// stay out of anything that prints commands.
impl std::fmt::Debug for Request {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Enqueue { message, .. } => write!(f, "Enqueue({})", message.kind.as_str()),
            Self::Status { id, .. } => write!(f, "Status({id})"),
            Self::Cancel { id, .. } => write!(f, "Cancel({id})"),
            Self::Queue { .. } => f.write_str("Queue"),
            Self::Prepared { job, .. } => write!(f, "Prepared({job})"),
            Self::NotPrepared { job, .. } => write!(f, "NotPrepared({job})"),
        }
    }
}

/// Each account's id and command sender.
type Accounts = Arc<RwLock<Vec<(String, UnboundedSender<Command>)>>>;

/// What the settings page says about the server.
#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Off,
    Starting,
    Listening(SocketAddr),
    Failed(String),
}

/// The server as the window runs it: [`Service::sync`] starts, moves or
/// stops it to match the settings.
pub struct Service {
    accounts: Accounts,
    ids: Vec<String>,
    limit: Arc<AtomicUsize>,
    /// The token in use, once the server has read it from the keyring.
    token: Arc<RwLock<Option<String>>>,
    running: Option<Running>,
    /// An address that could not be bound, so it is not tried again every
    /// frame.
    failed: Option<(Wanted, String)>,
}

/// The address and port the settings ask for, as written there.
type Wanted = (String, u16);

struct Running {
    wanted: Wanted,
    status: Arc<Mutex<Status>>,
    /// Dropping it stops the server.
    _stop: oneshot::Sender<()>,
}

impl Default for Service {
    fn default() -> Self {
        Self {
            accounts: Accounts::default(),
            ids: Vec::new(),
            limit: Arc::new(AtomicUsize::new(DEFAULT_QUEUE_LIMIT as usize)),
            token: Arc::default(),
            running: None,
            failed: None,
        }
    }
}

impl Service {
    /// Matches the server to the settings and the linked accounts. Cheap
    /// when nothing changed, so the window calls it every frame. `waker`
    /// redraws the settings page when the server's status changes.
    pub fn sync(
        &mut self,
        settings: &crate::settings::Settings,
        accounts: &[crate::account::Account],
        waker: &crate::backend::Waker,
    ) {
        let same = self.ids.len() == accounts.len()
            && self
                .ids
                .iter()
                .zip(accounts)
                .all(|(id, account)| id == account.id.as_str());
        if !same {
            self.ids = accounts
                .iter()
                .map(|account| account.id.0.clone())
                .collect();
            *self
                .accounts
                .write()
                .unwrap_or_else(PoisonError::into_inner) = accounts
                .iter()
                .map(|account| (account.id.0.clone(), account.backend.http_api_sender()))
                .collect();
        }
        self.limit.store(
            settings.http_api_queue_limit.max(1) as usize,
            Ordering::Relaxed,
        );
        if !settings.http_api {
            self.running = None;
            self.failed = None;
            return;
        }
        let wanted = (
            settings.http_api_address.trim().to_owned(),
            settings.http_api_port,
        );
        // Only the demo's backends are offline. Its data is made up, and the
        // keyring and the port are the real ones: it never starts the server.
        if accounts.iter().any(|account| account.backend.is_offline()) {
            self.running = None;
            self.failed = Some((wanted, "the demo never starts the HTTP API".to_owned()));
            return;
        }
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

    pub fn status(&self) -> Status {
        match (&self.running, &self.failed) {
            (Some(running), _) => running
                .status
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
            (None, Some((_, error))) => Status::Failed(error.clone()),
            (None, None) => Status::Off,
        }
    }

    /// The token clients must send, while the server runs.
    pub fn token(&self) -> Option<String> {
        self.running.as_ref()?;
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
            .name("zapfast-http-api-token".into())
            .spawn(move || {
                let _turn = token::TURN.lock().unwrap_or_else(PoisonError::into_inner);
                match token::regenerate() {
                    Ok(new) => *token.write().unwrap_or_else(PoisonError::into_inner) = Some(new),
                    Err(error) => log::warn!("could not replace the HTTP API token: {error:#}"),
                }
            });
        if let Err(error) = spawned {
            log::warn!("could not replace the HTTP API token: {error}");
        }
    }

    fn start(&mut self, wanted: Wanted, waker: crate::backend::Waker) {
        let address = match wanted.0.parse::<IpAddr>() {
            Ok(ip) => SocketAddr::new(ip, wanted.1),
            Err(_) => {
                self.failed = Some((wanted, "the address is not an IP address".to_owned()));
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
                log::warn!("the HTTP API could not listen on {address}: {error}");
                self.failed = Some((wanted, error.to_string()));
                return;
            }
        };
        // Each start reads the token again; until then there is none to show.
        *self.token.write().unwrap_or_else(PoisonError::into_inner) = None;
        let status = Arc::new(Mutex::new(Status::Starting));
        let (stop, stopped) = oneshot::channel();
        let shared = Arc::new(server::Shared {
            accounts: Arc::clone(&self.accounts),
            token: Arc::clone(&self.token),
            limit: Arc::clone(&self.limit),
            uploads: tokio::sync::Semaphore::new(server::UPLOADS_AT_ONCE),
        });
        let thread_status = Arc::clone(&status);
        let spawned = std::thread::Builder::new()
            .name("zapfast-http-api".into())
            .spawn(move || {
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
                let loaded = {
                    let _turn = token::TURN.lock().unwrap_or_else(PoisonError::into_inner);
                    token::load_or_create().map(|token| {
                        *shared.token.write().unwrap_or_else(PoisonError::into_inner) = Some(token);
                    })
                };
                if let Err(error) = loaded {
                    log::warn!("the HTTP API has no token: {error:#}");
                    return set(Status::Failed(format!("{error:#}")));
                }
                set(Status::Listening(address));
                log::info!("the HTTP API listens on {address}");
                runtime.block_on(server::serve(listener, shared, stopped));
            });
        match spawned {
            Ok(_) => {
                self.running = Some(Running {
                    wanted,
                    status,
                    _stop: stop,
                });
            }
            Err(error) => self.failed = Some((wanted, error.to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_that_is_no_ip_fails_once_and_off_clears_it() {
        let mut service = Service::default();
        let waker = crate::backend::Waker::default();
        let mut settings = crate::settings::Settings {
            http_api: true,
            http_api_address: "localhost".into(),
            ..Default::default()
        };
        service.sync(&settings, &[], &waker);
        assert!(matches!(service.status(), Status::Failed(_)));
        assert!(service.running.is_none(), "nothing listens");
        assert_eq!(service.token(), None);
        settings.http_api = false;
        service.sync(&settings, &[], &waker);
        assert_eq!(service.status(), Status::Off);
    }

    #[test]
    fn the_demo_never_listens_or_touches_the_keyring() {
        let root = tempfile::tempdir().unwrap();
        let settings = crate::settings::Settings {
            http_api: true,
            ..Default::default()
        };
        let (mut app, _events) =
            crate::app::App::headless(crate::paths::AppDirs::under(root.path()), settings);
        let waker = crate::backend::Waker::default();
        app.http_api.sync(&app.settings, &app.accounts, &waker);
        assert!(matches!(app.http_api.status(), Status::Failed(_)));
        assert!(app.http_api.running.is_none());
    }
}
