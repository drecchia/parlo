//! Parlo (fork): records the calls answered or made here and transcribes them
//! through a remote speech-to-text provider (issue #58).
//!
//! Off by default. When recording is on, a call's two sides are copied, as
//! the call hears and says them, from the channels between the devices and
//! the engine ([`recorder::tap`]), and written as one Ogg Opus file per call
//! into a folder the user chose ([`store`] has the layout). Transcription is
//! a second setting that needs recording on: with it, the recording is sent
//! to the provider once the call is over, cut into parts of about ten
//! minutes; without it, nothing leaves this computer. The transcript lands
//! beside the audio as Markdown and in the account's encrypted archive, keyed
//! by the chat and the call id, never by the call's entry in the chat, which
//! the phone's own call-log message replaces.
//!
//! The pieces:
//! - [`recorder`]: the tap on the call's audio and the thread that encodes it;
//! - [`store`]: the folder layout, each call's `.json`, and the listing;
//! - [`provider`]: the provider, its endpoint, and the key in the OS keyring;
//! - [`window`]: what the window knows of the transcripts and the recording;
//! - [`ui`]: the bands, the recording banner and the "Recorded calls" list;
//! - [`i18n`]: this feature's own catalogs, read through the app's gettext.
//!
//! Only voice is recorded, never video. Only calls up on this device can be
//! recorded: a call answered on the phone never reaches this device's media.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::model::ChatId;

pub mod i18n;
pub mod provider;
pub mod recorder;
pub mod store;
pub mod ui;
pub mod window;

/// How long one part of a recording lasts before the next one starts. Ten
/// minutes of Opus is about two megabytes, far under the 25 MB providers
/// accept, and a part is transcribed well within the request's time limit.
pub const PART_SECONDS: u32 = 10 * 60;

/// The remote speech-to-text service. Every one speaks an OpenAI-compatible
/// `POST /audio/transcriptions`; only the default endpoint and model differ.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Provider {
    #[default]
    #[serde(rename = "openai")]
    OpenAiCompatible,
    #[serde(rename = "grok")]
    Grok,
    #[serde(rename = "gemini")]
    Gemini,
}

impl Provider {
    pub const ALL: [Provider; 3] = [Self::OpenAiCompatible, Self::Grok, Self::Gemini];

    /// The provider's name, which is the same in every language.
    pub fn label(self) -> &'static str {
        match self {
            Self::OpenAiCompatible => "OpenAI-compatible",
            Self::Grok => "Grok",
            Self::Gemini => "Gemini",
        }
    }

    pub fn default_base_url(self) -> &'static str {
        match self {
            Self::OpenAiCompatible => "https://api.openai.com/v1",
            Self::Grok => "https://api.x.ai/v1",
            Self::Gemini => "https://generativelanguage.googleapis.com/v1beta/openai",
        }
    }

    pub fn default_model(self) -> &'static str {
        "whisper-1"
    }
}

/// How the two sides are laid out in the recording.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Channels {
    /// Both sides mixed into one channel: what every provider takes.
    #[default]
    #[serde(rename = "mono")]
    Mono,
    /// Our side on the left, the others on the right, for a provider (or a
    /// later listen) that tells the channels apart.
    #[serde(rename = "stereo")]
    Stereo,
}

impl Channels {
    pub fn count(self) -> u8 {
        match self {
            Self::Mono => 1,
            Self::Stereo => 2,
        }
    }
}

/// The feature's settings, one value for every account.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Record the calls up on this device. Off by default.
    pub enabled: bool,
    /// Send each recording to the provider when its call ends. Off by
    /// default, and only in effect while recording is on
    /// ([`Config::transcribes`]).
    pub transcribe: bool,
    /// Where each call's audio and transcript go. `None` uses
    /// [`default_folder`].
    pub folder: Option<PathBuf>,
    pub provider: Provider,
    /// The provider's endpoint. Empty uses the provider's default.
    pub base_url: String,
    /// The provider's model. Empty uses the provider's default.
    pub model: String,
    pub channels: Channels,
}

impl Config {
    /// Whether recordings are transcribed: never without recording.
    pub fn transcribes(&self) -> bool {
        self.enabled && self.transcribe
    }

    /// The folder recordings go to.
    pub fn folder(&self) -> PathBuf {
        self.folder.clone().unwrap_or_else(default_folder)
    }

    /// The endpoint, with the provider's default when none was typed.
    pub fn base_url(&self) -> String {
        let url = self.base_url.trim();
        if url.is_empty() {
            self.provider.default_base_url().to_owned()
        } else {
            url.to_owned()
        }
    }

    /// The model, with the provider's default when none was typed.
    pub fn model(&self) -> String {
        let model = self.model.trim();
        if model.is_empty() {
            self.provider.default_model().to_owned()
        } else {
            model.to_owned()
        }
    }

    /// What a worker needs, the folder resolved for one account.
    pub fn for_account(&self, account: &crate::model::AccountId) -> WorkerConfig {
        WorkerConfig {
            enabled: self.enabled,
            transcribe: self.transcribes(),
            folder: account_folder(&self.folder(), account),
            provider: self.provider,
            base_url: self.base_url(),
            model: self.model(),
            channels: self.channels,
        }
    }
}

/// [`Config`] as one account's worker uses it.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkerConfig {
    /// Record calls.
    pub enabled: bool,
    /// Send recordings to the provider; never true without `enabled`.
    pub transcribe: bool,
    /// This account's own folder inside the chosen one.
    pub folder: PathBuf,
    pub provider: Provider,
    pub base_url: String,
    pub model: String,
    pub channels: Channels,
}

/// The folder used when none was chosen: "Parlo calls" in the user's
/// documents, else in their home, else beside the working directory.
pub fn default_folder() -> PathBuf {
    let base = directories::UserDirs::new()
        .and_then(|dirs| {
            dirs.document_dir()
                .map(Path::to_path_buf)
                .or_else(|| Some(dirs.home_dir().to_path_buf()))
        })
        .unwrap_or_else(|| PathBuf::from("."));
    base.join(format!("{} calls", crate::brand::NAME))
}

/// One account's folder inside the chosen one, so two linked accounts never
/// mix their calls.
pub fn account_folder(folder: &Path, account: &crate::model::AccountId) -> PathBuf {
    let safe: String = account
        .as_str()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    folder.join(format!("account-{safe}"))
}

/// Where a call's transcription stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum State {
    /// The call is still being recorded.
    #[serde(rename = "recording")]
    Recording,
    /// Recorded with transcription off: the audio only.
    #[serde(rename = "recorded")]
    Recorded,
    /// The parts are with the provider.
    #[serde(rename = "transcribing")]
    Transcribing,
    #[serde(rename = "done")]
    Done,
    #[serde(rename = "failed")]
    Failed,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Recording => "recording",
            Self::Recorded => "recorded",
            Self::Transcribing => "transcribing",
            Self::Done => "done",
            Self::Failed => "failed",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "recording" => Self::Recording,
            "recorded" => Self::Recorded,
            "transcribing" => Self::Transcribing,
            "done" => Self::Done,
            "failed" => Self::Failed,
            _ => return None,
        })
    }
}

/// One recorded call, as the archive keeps it and the window shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    pub chat: ChatId,
    pub call_id: String,
    /// When the call began, Unix seconds: what ties the record to the call's
    /// entry in the chat, whoever filed that entry.
    pub began: i64,
    pub from_me: bool,
    pub state: State,
    pub text: Option<String>,
    /// Why the last try failed.
    pub error: Option<String>,
    /// The call's audio; the `.json` and the `.md` sit beside it.
    pub audio: PathBuf,
}

impl Record {
    /// The transcript's file, which is there once the state is done.
    pub fn transcript(&self) -> PathBuf {
        self.audio.with_extension("md")
    }
}

/// Whether the recording of the call on screen runs or waits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recording {
    Running,
    Paused,
    /// Over: the banner goes.
    Stopped,
}

/// What the window asks of a worker.
#[derive(Clone, Debug)]
pub enum Command {
    /// The settings, at start and whenever they change.
    Configure(WorkerConfig),
    /// Pauses or resumes the recording of the call with this generation.
    Pause { generation: u64, paused: bool },
    /// Transcribes a recorded call again, after a failure.
    Retry { chat: ChatId, call_id: String },
    /// Opens the system's folder picker.
    PickFolder,
    /// Reads a chat's recorded calls from the folder.
    List { chat: ChatId },
    /// Saves a copy of a recording where the user picks.
    SaveCopy { audio: PathBuf },
    /// A transcription task's answer (internal).
    Finished {
        chat: ChatId,
        call_id: String,
        result: Result<String, String>,
    },
}

/// What a worker tells the window.
#[derive(Clone, Debug)]
pub enum Event {
    /// Every record the account has, sent once the worker is configured.
    All(Vec<Record>),
    /// One record, new or changed.
    Updated(Record),
    /// The call with this generation is recorded, paused, or no longer.
    Recording { generation: u64, state: Recording },
    /// The folder picker's choice.
    FolderPicked(PathBuf),
    /// A chat's recorded calls, newest first.
    Listed {
        chat: ChatId,
        calls: Vec<store::Listed>,
    },
}

/// What the interface asks of the window.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Pauses or resumes the recording of the call on screen.
    Pause(bool),
    /// Transcribes a recorded call again.
    Retry {
        chat: ChatId,
        call_id: String,
    },
    /// Opens the folder picker.
    PickFolder,
    /// Uses the default folder again.
    DefaultFolder,
    /// Turns recording on (after the warning) or off.
    Enable(bool),
    /// Turns transcription of the recordings on or off.
    Transcribe(bool),
    /// Opens the "Recorded calls" list of a chat.
    ShowRecorded(ChatId),
    CloseRecorded,
    /// Plays or pauses a recording in the app's player.
    Play(PathBuf),
    /// Saves a copy of a recording.
    SaveCopy(PathBuf),
    /// Saves (or, empty, removes) the provider's key in the OS keyring.
    SaveKey(String),
    ClearKey,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::AccountId;

    #[test]
    fn it_is_off_by_default() {
        let config = Config::default();
        assert!(!config.enabled);
        assert!(!config.transcribe);
        assert_eq!(config.channels, Channels::Mono);
        let parsed: Config = serde_json::from_str("{}").unwrap();
        assert_eq!(parsed, config);
    }

    #[test]
    fn transcription_needs_recording_but_not_the_other_way() {
        let mut config = Config {
            transcribe: true,
            ..Config::default()
        };
        let account = AccountId("1".into());
        assert!(!config.transcribes());
        assert!(!config.for_account(&account).transcribe);
        config.enabled = true;
        assert!(config.transcribes());
        assert!(config.for_account(&account).transcribe);
        config.transcribe = false;
        assert!(config.for_account(&account).enabled);
        assert!(!config.for_account(&account).transcribe);
    }

    #[test]
    fn empty_fields_take_the_providers_defaults() {
        let mut config = Config {
            provider: Provider::Grok,
            ..Config::default()
        };
        assert_eq!(config.base_url(), "https://api.x.ai/v1");
        assert_eq!(config.model(), "whisper-1");
        config.base_url = " http://localhost:8000/v1 ".into();
        config.model = "large-v3".into();
        assert_eq!(config.base_url(), "http://localhost:8000/v1");
        assert_eq!(config.model(), "large-v3");
    }

    #[test]
    fn each_account_gets_a_folder_of_its_own() {
        let config = Config {
            folder: Some(PathBuf::from("/calls")),
            ..Config::default()
        };
        let one = config.for_account(&AccountId("1".into()));
        let two = config.for_account(&AccountId("2".into()));
        assert_eq!(one.folder, PathBuf::from("/calls/account-1"));
        assert_ne!(one.folder, two.folder);
        // An id never escapes the chosen folder.
        let odd = account_folder(Path::new("/calls"), &AccountId("../x".into()));
        assert_eq!(odd, PathBuf::from("/calls/account-x"));
    }

    #[test]
    fn states_round_trip_through_their_names() {
        for state in [
            State::Recording,
            State::Recorded,
            State::Transcribing,
            State::Done,
            State::Failed,
        ] {
            assert_eq!(State::parse(state.as_str()), Some(state));
        }
        assert_eq!(State::parse("other"), None);
    }
}
