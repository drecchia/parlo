//! The local HTTP API: other programs send messages through the linked
//! accounts. It stays off until Settings turns it on, listens on 127.0.0.1
//! unless Settings names another address, and every route except
//! `/v1/health` and `/swagger.json` needs the bearer token kept in the OS
//! keyring (`http_api/token.rs`).
//!
//! The window owns the accounts, so the server runs here, on a thread and
//! runtime of its own, and reaches each account's worker through a clone of
//! its command sender. Each worker keeps its queue in its own archive and
//! sends one message at a time (`backend/worker/http_queue.rs`), paced by
//! the `send-pacing` library: see `docs/HTTP_API_PACING.md`.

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

/// Why a job failed, for a program to act on; `error` says it in words.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Failure {
    /// WhatsApp or the job itself refused it; trying again will not help.
    Rejected,
    /// Every attempt met a temporary failure.
    RetriesExhausted,
    /// It may have reached WhatsApp: never sent again on its own.
    OutcomeUnknown,
}

impl Failure {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rejected => "rejected",
            Self::RetriesExhausted => "retries_exhausted",
            Self::OutcomeUnknown => "outcome_unknown",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "rejected" => Self::Rejected,
            "retries_exhausted" => Self::RetriesExhausted,
            "outcome_unknown" => Self::OutcomeUnknown,
            _ => return None,
        })
    }
}

/// Where a queued job stands in the pacing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// Jobs before it are still queued or sending.
    WaitingTurn,
    /// The head, inside its modelled preparation time.
    Preparing,
    /// Prepared, held by a limit (`blocked_by`).
    WaitingLimits,
    /// Waiting for a retry after a temporary failure.
    Backoff,
}

/// The modelled durations of a job's preparation, in milliseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct ComponentsMs {
    pub read: u64,
    pub think: u64,
    pub reflect: u64,
    #[serde(rename = "type")]
    pub typing: u64,
    pub correct: u64,
    pub media: u64,
}

/// The account's rest at the moment, for the head of its queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct RestNow {
    /// `quiet_window`, `sleep`, `long_break` or `short_break`: the interval
    /// of the merged rest that ends last.
    pub kind: &'static str,
    /// When the merged rest ends.
    pub until: i64,
}

/// A job's pacing, as the API shows it. Times are milliseconds since the
/// Unix epoch. `send_at` is an estimate; the check right before the send
/// decides.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Pacing {
    /// Only while the job is queued.
    pub phase: Option<Phase>,
    /// The limit holding the head: `offline`, `clock`, or one of
    /// `send_pacing::Blocker`'s names (a rest among them).
    pub blocked_by: Option<&'static str>,
    pub send_at: Option<i64>,
    /// For the head, while the account rests.
    pub rest: Option<RestNow>,
    /// The fields below exist once the job started preparing.
    pub prep_started_at: Option<i64>,
    /// When the preparation ends, counting the rest that interrupts it.
    pub prepared_at: Option<i64>,
    /// `archive` when received messages were read, else `none`.
    pub read_source: Option<&'static str>,
    pub read_words: Option<u64>,
    pub read_messages: Option<u32>,
    pub capped: Option<bool>,
    pub no_history: Option<bool>,
    pub components_ms: Option<ComponentsMs>,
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
    /// Set once the job failed.
    pub failure: Option<Failure>,
    /// Milliseconds since the Unix epoch.
    pub created_at: i64,
    pub updated_at: i64,
    /// When a retry after a temporary failure may start.
    pub retry_at: Option<i64>,
    /// While queued, and once it started preparing.
    pub pacing: Option<Pacing>,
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
    /// The pacing settings, sent by the window when they or the accounts
    /// change. Nothing is sent before the first.
    Pacing(Box<send_pacing::Config>),
    /// The head's wait ended.
    Wake,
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
            Self::Pacing(_) => f.write_str("Pacing"),
            Self::Wake => f.write_str("Wake"),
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
    /// The pacing settings the workers were last sent.
    pacing: Option<send_pacing::Config>,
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
            pacing: None,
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
        // The queues drain while the server is off too, so they always get
        // the pacing settings.
        if !same || self.pacing.as_ref() != Some(&settings.http_api_pacing) {
            let pacing = settings.http_api_pacing.clone();
            for (_, sender) in self
                .accounts
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
            {
                let request = Request::Pacing(Box::new(pacing.clone()));
                let _ = sender.send(Command::HttpApi(request));
            }
            self.pacing = Some(pacing);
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

/// Reads the pacing settings leniently: a field of the wrong type or out of
/// range goes back to its default, and the log names the field only. The
/// rest of the settings file is never lost over it.
pub fn pacing_setting<'de, D>(deserializer: D) -> Result<send_pacing::Config, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(pacing_from_value(value))
}

fn pacing_from_value(value: serde_json::Value) -> send_pacing::Config {
    let defaults = send_pacing::Config::default();
    let Ok(serde_json::Value::Object(mut fields)) = serde_json::to_value(&defaults) else {
        return defaults;
    };
    let serde_json::Value::Object(given) = value else {
        log::warn!("the HTTP API pacing settings are not an object; using the defaults");
        return defaults;
    };
    let mut invalid = Vec::new();
    for (name, field) in given {
        let Some(slot) = fields.get_mut(&name) else {
            continue;
        };
        let previous = std::mem::replace(slot, field);
        let readable = serde_json::from_value::<send_pacing::Config>(serde_json::Value::Object(
            fields.clone(),
        ))
        .is_ok();
        if !readable {
            fields.insert(name.clone(), previous);
            invalid.push(name);
        }
    }
    let config = serde_json::from_value(serde_json::Value::Object(fields)).unwrap_or(defaults);
    let (config, repaired) = config.repaired();
    invalid.extend(repaired.into_iter().map(str::to_owned));
    if !invalid.is_empty() {
        log::warn!(
            "HTTP API pacing settings out of range, back to their defaults: {}",
            invalid.join(", ")
        );
    }
    config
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
    fn every_account_gets_the_pacing_settings_when_they_change_server_off_too() {
        let mut service = Service::default();
        let waker = crate::backend::Waker::default();
        let (sender, mut inbox) = tokio::sync::mpsc::unbounded_channel();
        *service.accounts.write().unwrap() = vec![("1".into(), sender)];
        let mut settings = crate::settings::Settings::default();
        assert!(!settings.http_api);
        let mut received = || {
            let mut configs = Vec::new();
            while let Ok(command) = inbox.try_recv() {
                if let Command::HttpApi(Request::Pacing(config)) = command {
                    configs.push(*config);
                }
            }
            configs
        };
        service.sync(&settings, &[], &waker);
        assert_eq!(received(), [send_pacing::Config::default()]);
        service.sync(&settings, &[], &waker);
        assert_eq!(received(), [], "unchanged: nothing sent");
        settings.http_api_pacing.per_minute = 1;
        service.sync(&settings, &[], &waker);
        assert_eq!(received()[0].per_minute, 1);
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

    #[test]
    fn pacing_settings_read_leniently_and_old_files_get_the_defaults() {
        use crate::settings::Settings;
        let old: Settings = serde_json::from_str(r#"{"http_api": true}"#).unwrap();
        assert_eq!(old.http_api_pacing, send_pacing::Config::default());
        let read: Settings = serde_json::from_str(
            r#"{"http_api_port": 9000, "http_api_pacing": {
                "per_minute": 2, "typing_wpm": "fast", "per_hour": 0,
                "quiet_start": "7:00", "quiet_end": "06:30", "unknown": 1}}"#,
        )
        .unwrap();
        assert_eq!(read.http_api_port, 9000, "the rest of the file is kept");
        let pacing = &read.http_api_pacing;
        let defaults = send_pacing::Config::default();
        assert_eq!(pacing.per_minute, 2);
        assert_eq!(pacing.typing_wpm, defaults.typing_wpm);
        assert_eq!(pacing.per_hour, defaults.per_hour);
        assert_eq!(pacing.quiet_start, defaults.quiet_start);
        assert_eq!(pacing.quiet_end.to_string(), "06:30");
        assert_eq!(pacing.validate(), Ok(()));
        let written = serde_json::to_value(&read).unwrap();
        assert_eq!(written["http_api_pacing"]["quiet_end"], "06:30");
        let again: Settings = serde_json::from_value(written).unwrap();
        assert_eq!(&again.http_api_pacing, pacing);
    }
}
