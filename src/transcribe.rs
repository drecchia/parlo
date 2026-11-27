//! Optional, private remote audio transcription.
//!
//! Transcription is provider-neutral: every provider speaks an
//! OpenAI-compatible `POST /audio/transcriptions` endpoint, so the same
//! multipart request works for OpenAI, Grok, Gemini, and any self-hosted
//! compatible server. Parlo (fork, #125): the provider is one of Settings >
//! Providers ([`crate::llm_providers`]), chosen by its id; its endpoint and
//! its API key are resolved from there only when a recording is sent, off
//! the window's thread. The key lives in the OS keyring, never in settings
//! or logs. The model stays this feature's own.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::llm_providers::{self, Kind, Provider, Resolved};
use crate::settings::Settings;

pub mod auto;
pub mod i18n;
pub mod migration;

/// The model asked for when the setting is left empty.
pub const DEFAULT_MODEL: &str = "whisper-1";
/// Why nothing can be transcribed: no provider is chosen.
pub const NOT_CONFIGURED: &str = "Choose a provider for transcription in Settings.";
/// Why nothing can be transcribed: the model is blank.
pub const MODEL_EMPTY: &str = "Transcription model is not configured";

/// A remote-transcription configuration: a copy of the chosen provider,
/// without its key, and the model.
#[derive(Clone, Debug, PartialEq)]
pub struct TranscriptionConfig {
    pub provider: Provider,
    pub model: String,
}

impl TranscriptionConfig {
    /// `provider` with `model`, or [`DEFAULT_MODEL`] when it is empty.
    pub fn new(provider: Provider, model: &str) -> Self {
        let model = match model.trim() {
            "" => DEFAULT_MODEL,
            model => model,
        };
        Self {
            provider,
            model: model.to_owned(),
        }
    }

    /// The configuration Settings names, or why there is none (in English,
    /// for [`i18n::error_text`]): no provider chosen, or the chosen one was
    /// removed from Settings > Providers. Reads the settings only.
    pub fn from_settings(settings: &Settings) -> Result<Self, &'static str> {
        let id = settings
            .transcription_llm_provider
            .as_ref()
            .ok_or(NOT_CONFIGURED)?;
        let provider = llm_providers::find(settings, id).ok_or(llm_providers::UNKNOWN)?;
        Ok(Self::new(provider.clone(), &settings.transcription_model))
    }
}

/// Whether voice messages can be offered for transcription: a provider is
/// chosen, even one removed since, whose request then fails with a clear
/// reason in the bubble.
pub fn chosen(settings: &Settings) -> bool {
    settings.transcription_llm_provider.is_some()
}

/// A request ready to be sent: the provider's endpoint, its key, the model.
#[derive(Clone)]
pub struct Request {
    provider_kind: String,
    model: String,
    /// Validated base URL without a trailing slash.
    base_url: String,
    api_key: Option<Zeroizing<String>>,
}

impl std::fmt::Debug for Request {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Request")
            .field("provider_kind", &self.provider_kind)
            .field("model", &self.model)
            .field("base_url", &self.base_url)
            .field("api_key", &self.api_key.as_ref().map(|_| "<hidden>"))
            .finish()
    }
}

/// A finished transcription together with the hash of its source audio.
#[derive(Clone, Debug)]
pub struct Completed {
    pub text: String,
    pub source_sha256: String,
    pub provider_kind: String,
    pub model: String,
}

/// The name a provider's kind is filed under in the transcription cache.
fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::OpenAi => "openai",
        Kind::OpenRouter => "openrouter",
        Kind::Grok => "grok",
        Kind::Gemini => "gemini",
        Kind::Local => "local",
    }
}

impl Request {
    /// Resolves the provider's endpoint and key from Settings > Providers.
    /// Reads the OS keyring, so it blocks: never on the window's thread. The
    /// error is English, one of [`llm_providers`]' messages where it can be.
    pub fn resolve(config: &TranscriptionConfig) -> Result<Self, String> {
        let resolved = llm_providers::resolve_provider(&config.provider)
            .map_err(|error| error.message().to_owned())?;
        Self::build(resolved, &config.model).map_err(str::to_owned)
    }

    /// Checks a resolved provider's endpoint as Settings > Providers does (a
    /// local server without a key may use plain HTTP on the network) and
    /// the model.
    pub fn build(resolved: Resolved, model: &str) -> Result<Self, &'static str> {
        let local_network = resolved.kind == Kind::Local && resolved.api_key.is_none();
        llm_providers::validate_endpoint(&resolved.endpoint, local_network)?;
        let model = model.trim();
        if model.is_empty() {
            return Err(MODEL_EMPTY);
        }
        Ok(Self {
            provider_kind: kind_name(resolved.kind).to_owned(),
            model: model.to_owned(),
            base_url: llm_providers::normalize_endpoint(&resolved.endpoint),
            api_key: resolved.api_key,
        })
    }

    /// The provider's transcription endpoint.
    pub fn endpoint(&self) -> String {
        format!("{}/audio/transcriptions", self.base_url)
    }

    /// Assembles the multipart body. Nothing is sent here.
    pub fn multipart(
        &self,
        bytes: Vec<u8>,
        file_name: String,
    ) -> reqwest::blocking::multipart::Form {
        reqwest::blocking::multipart::Form::new()
            .text("model", self.model.clone())
            .part(
                "file",
                reqwest::blocking::multipart::Part::bytes(bytes).file_name(file_name),
            )
    }
}

/// Sends the recording to the provider and returns the transcription text and
/// the source hash. The key goes only in the `Authorization` header and never
/// appears in an error or log message.
pub fn transcribe(request: &Request, path: &Path) -> std::result::Result<Completed, String> {
    let bytes =
        std::fs::read(path).map_err(|error| format!("Could not read the recording: {error}"))?;
    let source_sha256 = sha256_hex(&bytes);
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "audio.ogg".to_owned());
    let form = request.multipart(bytes, file_name);
    crate::proxy::https_ready();
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(120))
        .build()
        .map_err(|error| format!("Could not prepare the transcription request: {error}"))?;
    let mut post = client.post(request.endpoint()).multipart(form);
    if let Some(key) = &request.api_key {
        post = post.bearer_auth(key.as_str());
    }
    // The error's URL is the endpoint, which carries no key.
    let response = post
        .send()
        .map_err(|error| format!("Transcription request failed: {error}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "Transcription failed with HTTP {}",
            response.status().as_u16()
        ));
    }
    // Read and parse the body without ever echoing it into an error, so a
    // provider that mirrors the audio back cannot reach the log.
    let body = response
        .text()
        .map_err(|error| format!("The transcription response could not be read: {error}"))?;
    #[derive(serde::Deserialize)]
    struct Response {
        text: String,
    }
    let parsed: Response = serde_json::from_str(&body)
        .map_err(|_| "The transcription response was not understood".to_owned())?;
    let text = parsed.text.trim().to_owned();
    if text.is_empty() {
        return Err("The transcription came back empty".to_owned());
    }
    Ok(Completed {
        text,
        source_sha256,
        provider_kind: request.provider_kind.clone(),
        model: request.model.clone(),
    })
}

/// Hex-encodes a digest for the transcription cache.
fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// What the window knows of a chat's voice-message transcriptions: the text
/// of each one done, which are under way, and why one failed. Kept per chat
/// on the interface side; the archive holds only finished texts.
#[derive(Clone, Debug, Default)]
pub struct Transcripts {
    text: HashMap<String, String>,
    pending: HashSet<String>,
    failed: HashMap<String, String>,
}

/// One message's transcription, as the bubble's band draws it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Band<'a> {
    /// Sent to the provider, no answer yet.
    Pending,
    /// The provider's text.
    Text(&'a str),
    /// Why the last try failed.
    Failed(&'a str),
}

impl Transcripts {
    /// A message's finished transcript.
    pub fn get(&self, message: &str) -> Option<&String> {
        self.text.get(message)
    }

    /// What the band under `message` shows, if anything.
    pub fn band(&self, message: &str) -> Option<Band<'_>> {
        if self.pending.contains(message) {
            return Some(Band::Pending);
        }
        if let Some(text) = self.text.get(message) {
            return Some(Band::Text(text));
        }
        self.failed
            .get(message)
            .map(|error| Band::Failed(error.as_str()))
    }

    /// A transcription was asked for: the band says so until it answers.
    pub fn start(&mut self, message: String) {
        self.failed.remove(&message);
        self.pending.insert(message);
    }

    /// A transcript arrived, fresh or from the archive.
    pub fn insert(&mut self, message: String, text: String) {
        self.pending.remove(&message);
        self.failed.remove(&message);
        self.text.insert(message, text);
    }

    /// A transcription failed. A transcript already shown stays.
    pub fn fail(&mut self, message: String, error: String) {
        self.pending.remove(&message);
        if !self.text.contains_key(&message) {
            self.failed.insert(message, error);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_transcription_band_follows_its_request() {
        let mut transcripts = Transcripts::default();
        assert_eq!(transcripts.band("voice"), None);
        transcripts.start("voice".into());
        assert_eq!(transcripts.band("voice"), Some(Band::Pending));
        transcripts.fail("voice".into(), "Timed out".into());
        assert_eq!(transcripts.band("voice"), Some(Band::Failed("Timed out")));
        transcripts.start("voice".into());
        assert_eq!(transcripts.band("voice"), Some(Band::Pending));
        transcripts.insert("voice".into(), "Hello".into());
        assert_eq!(transcripts.band("voice"), Some(Band::Text("Hello")));
        // A later failure (a second try) keeps the transcript on screen.
        transcripts.start("voice".into());
        transcripts.fail("voice".into(), "Timed out".into());
        assert_eq!(transcripts.band("voice"), Some(Band::Text("Hello")));
    }

    fn provider(kind: Kind, endpoint: &str) -> Provider {
        Provider {
            id: llm_providers::ProviderId::new(),
            name: "Fixture".into(),
            kind,
            endpoint: endpoint.into(),
        }
    }

    fn resolved(kind: Kind, endpoint: &str, key: Option<&str>) -> Resolved {
        Resolved {
            id: llm_providers::ProviderId::new(),
            name: "Fixture".into(),
            kind,
            endpoint: endpoint.into(),
            api_key: key.map(|key| Zeroizing::new(key.to_owned())),
        }
    }

    #[test]
    fn the_configuration_comes_from_the_chosen_global_provider() {
        let mut settings = Settings::default();
        assert_eq!(
            TranscriptionConfig::from_settings(&settings),
            Err(NOT_CONFIGURED)
        );
        assert!(!chosen(&settings));
        let grok = provider(Kind::Grok, "https://api.x.ai/v1");
        settings.llm_providers.push(grok.clone());
        settings.transcription_llm_provider = Some(grok.id.clone());
        assert!(chosen(&settings));
        let config = TranscriptionConfig::from_settings(&settings).unwrap();
        assert_eq!(config.provider, grok);
        assert_eq!(config.model, DEFAULT_MODEL, "an empty model is the default");
        settings.transcription_model = " gpt-4o-transcribe ".into();
        let config = TranscriptionConfig::from_settings(&settings).unwrap();
        assert_eq!(config.model, "gpt-4o-transcribe");
        // Removed from Settings > Providers: still chosen, so a click says why.
        settings.llm_providers.clear();
        assert_eq!(
            TranscriptionConfig::from_settings(&settings),
            Err(llm_providers::UNKNOWN)
        );
        assert!(chosen(&settings));
    }

    #[test]
    fn requests_join_the_endpoint_and_reject_misconfiguration() {
        let request = Request::build(
            resolved(
                Kind::OpenAi,
                "https://api.openai.com/v1/",
                Some("sk-fixture"),
            ),
            "whisper-1",
        )
        .unwrap();
        assert_eq!(
            request.endpoint(),
            "https://api.openai.com/v1/audio/transcriptions"
        );
        assert_eq!(request.provider_kind, "openai");
        assert!(
            !format!("{request:?}").contains("sk-fixture"),
            "the key stays out of Debug"
        );
        // Plain HTTP only to this computer, or a keyless local server.
        assert!(
            Request::build(
                resolved(Kind::OpenAi, "http://example.com/v1", Some("k")),
                "m"
            )
            .is_err()
        );
        assert!(
            Request::build(
                resolved(Kind::Local, "http://localhost:8000/v1", Some("k")),
                "m"
            )
            .is_ok()
        );
        assert!(
            Request::build(
                resolved(Kind::Local, "http://192.168.1.20:8000/v1", None),
                "m"
            )
            .is_ok()
        );
        assert!(
            Request::build(
                resolved(Kind::Local, "http://192.168.1.20:8000/v1", Some("k")),
                "m"
            )
            .is_err()
        );
        assert_eq!(
            Request::build(
                resolved(Kind::OpenAi, "https://api.openai.com/v1", Some("k")),
                "  "
            )
            .unwrap_err(),
            MODEL_EMPTY
        );
    }

    #[test]
    fn a_request_assembles_a_multipart_body_without_network() {
        let request = Request::build(
            resolved(Kind::Local, "http://127.0.0.1:8080/v1", None),
            "whisper-1",
        )
        .unwrap();
        assert!(request.api_key.is_none());
        let form = request.multipart(b"fixture audio".to_vec(), "note.ogg".to_owned());
        assert!(!form.boundary().is_empty());
    }

    #[test]
    fn source_hashes_are_deterministic() {
        assert_eq!(
            sha256_hex(b"fixture"),
            "f16d05ec6b29248d2c61adb1e9263f78e4f7bace1b955014a2d17872cfe4064d"
        );
    }
}
