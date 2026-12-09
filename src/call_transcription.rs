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
//! - [`provider`]: the request to the provider chosen among Settings >
//!   Providers ([`crate::llm_providers`]), which hands out its endpoint and key;
//! - [`window`]: what the window knows of the transcripts and the recording;
//! - [`ui`]: the bands, the recording banner and the "Recorded calls" list;
//! - [`i18n`]: this feature's own catalogs, read through the app's gettext.
//!
//! Only voice is recorded, never video. Only calls up on this device can be
//! recorded: a call answered on the phone never reaches this device's media.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::llm_providers::ProviderId;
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

/// The model asked for when none was typed: OpenAI's, which most
/// OpenAI-compatible speech-to-text servers also answer to.
pub const DEFAULT_MODEL: &str = "whisper-1";

/// The provider a worker sends recordings to, as the window found it in
/// Settings > Providers.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Chosen {
    /// None was chosen.
    #[default]
    Nothing,
    /// The chosen one was removed from Settings > Providers.
    Removed,
    /// A copy of the chosen one; its key is read from the keyring only when a
    /// recording is sent ([`crate::llm_providers::resolve_provider`]).
    Provider(crate::llm_providers::Provider),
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
    /// The provider recordings go to, one of Settings > Providers
    /// ([`crate::llm_providers`]), which keeps its endpoint and key.
    #[serde(rename = "llm_provider", skip_serializing_if = "Option::is_none")]
    pub provider: Option<ProviderId>,
    /// The provider's model. Empty uses [`DEFAULT_MODEL`].
    pub model: String,
    pub channels: Channels,
    /// The provider of the feature's own settings before it used Settings >
    /// Providers (`"openai"`, `"grok"` or `"gemini"`), read from an older
    /// settings file and kept until a provider is chosen, so the section can
    /// say why it needs one. Never written for anyone who did not have it.
    #[serde(rename = "provider", skip_serializing_if = "Option::is_none")]
    pub legacy_provider: Option<String>,
    /// The endpoint of those older settings, kept with
    /// [`Config::legacy_provider`]; empty when it was the provider's default.
    #[serde(rename = "base_url", skip_serializing_if = "String::is_empty")]
    pub legacy_base_url: String,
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

    /// The model, [`DEFAULT_MODEL`] when none was typed.
    pub fn model(&self) -> String {
        let model = self.model.trim();
        if model.is_empty() {
            DEFAULT_MODEL.to_owned()
        } else {
            model.to_owned()
        }
    }

    /// The chosen provider as Settings > Providers has it now.
    pub fn chosen(&self, providers: &[crate::llm_providers::Provider]) -> Chosen {
        match &self.provider {
            None => Chosen::Nothing,
            Some(id) => providers
                .iter()
                .find(|provider| provider.id == *id)
                .map_or(Chosen::Removed, |provider| {
                    Chosen::Provider(provider.clone())
                }),
        }
    }

    /// Whether these settings came from before the feature used Settings >
    /// Providers, with transcription on, and no provider was chosen since:
    /// the old endpoint and key were not carried over.
    pub fn needs_migration(&self) -> bool {
        self.legacy_provider.is_some() && self.provider.is_none() && self.transcribe
    }

    /// Settles settings read from before the feature used Settings >
    /// Providers, once at start: without transcription on there is nothing
    /// to tell, so the older fields go at once; with it, they stay for the
    /// section's notice until a provider is chosen. True when the older
    /// settings were there, so the key they used is removed from the
    /// keyring ([`provider::remove_legacy_key`]).
    pub fn migrate(&mut self) -> bool {
        if self.legacy_provider.is_none() && self.legacy_base_url.is_empty() {
            return false;
        }
        if !self.needs_migration() {
            self.legacy_provider = None;
            self.legacy_base_url.clear();
        }
        true
    }

    /// Chooses a provider, which ends the migration from the older settings.
    pub fn choose(&mut self, id: ProviderId) {
        self.provider = Some(id);
        self.legacy_provider = None;
        self.legacy_base_url.clear();
    }

    /// What a worker needs, the folder resolved for one account and the
    /// provider looked up in Settings > Providers.
    pub fn for_account(
        &self,
        account: &crate::model::AccountId,
        providers: &[crate::llm_providers::Provider],
    ) -> WorkerConfig {
        WorkerConfig {
            enabled: self.enabled,
            transcribe: self.transcribes(),
            folder: account_folder(&self.folder(), account),
            provider: self.chosen(providers),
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
    pub provider: Chosen,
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
    /// Sends the recordings to this provider of Settings > Providers.
    ChooseProvider(ProviderId),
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
        assert!(!config.for_account(&account, &[]).transcribe);
        config.enabled = true;
        assert!(config.transcribes());
        assert!(config.for_account(&account, &[]).transcribe);
        config.transcribe = false;
        assert!(config.for_account(&account, &[]).enabled);
        assert!(!config.for_account(&account, &[]).transcribe);
    }

    #[test]
    fn an_empty_model_is_the_default_one() {
        let mut config = Config::default();
        assert_eq!(config.model(), DEFAULT_MODEL);
        config.model = " large-v3 ".into();
        assert_eq!(config.model(), "large-v3");
    }

    #[test]
    fn the_provider_is_looked_up_in_settings_providers() {
        let providers = crate::llm_providers::demo_providers();
        let account = AccountId("1".into());
        let mut config = Config::default();
        assert_eq!(
            config.for_account(&account, &providers).provider,
            Chosen::Nothing
        );
        config.choose(providers[1].id.clone());
        assert_eq!(
            config.for_account(&account, &providers).provider,
            Chosen::Provider(providers[1].clone())
        );
        // Removed from Settings > Providers: the choice stays, and says so.
        assert_eq!(
            config.for_account(&account, &providers[..1]).provider,
            Chosen::Removed
        );
        assert!(config.provider.is_some());
    }

    #[test]
    fn older_settings_lose_their_endpoint_until_a_provider_is_chosen() {
        let old = r#"{"enabled":true,"transcribe":true,"provider":"grok",
            "base_url":"https://api.x.ai/v1","model":"whisper-large","channels":"stereo"}"#;
        let mut config: Config = serde_json::from_str(old).unwrap();
        assert!(config.migrate());
        assert!(config.enabled && config.transcribe);
        assert_eq!(config.model, "whisper-large");
        assert_eq!(config.channels, Channels::Stereo);
        assert_eq!(config.provider, None);
        assert!(config.needs_migration());
        assert_eq!(config.legacy_provider.as_deref(), Some("grok"));
        // Kept on save until a provider is chosen, so the notice stays.
        let saved = serde_json::to_value(&config).unwrap();
        assert_eq!(saved["provider"], "grok");
        assert_eq!(saved["base_url"], "https://api.x.ai/v1");

        let id = crate::llm_providers::ProviderId::new();
        config.choose(id.clone());
        assert!(!config.needs_migration());
        let saved = serde_json::to_value(&config).unwrap();
        assert_eq!(saved["llm_provider"], id.as_str());
        assert!(saved.get("provider").is_none());
        assert!(saved.get("base_url").is_none());
        let mut again: Config = serde_json::from_value(saved).unwrap();
        assert!(!again.migrate());
        assert_eq!(again, config);
    }

    #[test]
    fn older_settings_without_transcription_have_nothing_to_tell() {
        let old = r#"{"enabled":true,"provider":"openai","base_url":""}"#;
        let mut config: Config = serde_json::from_str(old).unwrap();
        assert!(!config.needs_migration());
        // The old key goes all the same, and so do the older fields.
        assert!(config.migrate());
        assert_eq!(config.legacy_provider, None);
        assert!(!config.migrate());
        assert!(config.enabled);
    }

    #[test]
    fn new_settings_never_write_the_older_fields() {
        let saved = serde_json::to_value(Config::default()).unwrap();
        assert!(saved.get("provider").is_none());
        assert!(saved.get("base_url").is_none());
        assert!(saved.get("llm_provider").is_none());
        assert!(!Config::default().needs_migration());
    }

    #[test]
    fn each_account_gets_a_folder_of_its_own() {
        let config = Config {
            folder: Some(PathBuf::from("/calls")),
            ..Config::default()
        };
        let one = config.for_account(&AccountId("1".into()), &[]);
        let two = config.for_account(&AccountId("2".into()), &[]);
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
