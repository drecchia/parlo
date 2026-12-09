//! The request a recorded call is sent in, to the provider chosen among
//! Settings > Providers ([`crate::llm_providers`]).
//!
//! Adapted from `feat/remote-transcription`'s `transcribe.rs` (duplicated so
//! the two features stay independent branches): an OpenAI-compatible
//! `POST {endpoint}/audio/transcriptions` with the audio as multipart. The
//! endpoint and the key come from [`crate::llm_providers::resolve_provider`],
//! which keeps the key in the OS keyring and hands it out only for the
//! endpoint it was saved for; it never reaches settings, a URL, an error or
//! the log.
//!
//! Before it used Settings > Providers, this feature kept a key of its own in
//! the keyring; [`remove_legacy_key`] deletes it.

use std::path::Path;
use std::time::Duration;

use keyring_core::api::CredentialStoreApi;
use zeroize::Zeroizing;

use super::{Chosen, WorkerConfig};
use crate::llm_providers::{self, Kind, ResolveError, Resolved};

/// Keyring service shared with the archive key.
const SERVICE: &str = "rocks.zapfast.ZapFast";
/// The identity of the key this feature kept before it used Settings >
/// Providers.
const LEGACY_KEY_IDENTITY: &str = "call-transcription-api-key";
/// How long one part may take: ten minutes of speech is usually transcribed
/// in well under a minute, but a busy provider can be slow.
const TIMEOUT: Duration = Duration::from_secs(300);

/// Why there is nothing to send to: no provider was chosen.
pub const NO_PROVIDER: &str =
    "No provider is chosen for call transcription. Choose one in Settings > Audio transcription.";

/// The chosen provider with its key, read from the keyring: blocks, so only
/// on a worker's blocking task. The error is English, one of
/// [`NO_PROVIDER`] or [`ResolveError::message`]'s.
pub fn resolve(config: &WorkerConfig) -> Result<Resolved, String> {
    match &config.provider {
        Chosen::Nothing => Err(NO_PROVIDER.to_owned()),
        Chosen::Removed => Err(ResolveError::Unknown.message().to_owned()),
        Chosen::Provider(provider) => {
            llm_providers::resolve_provider(provider).map_err(|error| error.message().to_owned())
        }
    }
}

/// A validated request: the endpoint, the model and the key.
#[derive(Clone)]
pub struct Request {
    model: String,
    base_url: String,
    /// `None` for a local server saved without a key.
    api_key: Option<Zeroizing<String>>,
}

impl std::fmt::Debug for Request {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Request")
            .field("model", &self.model)
            .field("base_url", &self.base_url)
            .field("api_key", &self.api_key.as_ref().map(|_| "<hidden>"))
            .finish()
    }
}

impl Request {
    /// The request to a resolved provider. Its endpoint is checked again as
    /// Settings > Providers checks it on save (HTTPS, or HTTP to this
    /// computer, or to the local network for a local server without a key),
    /// so a hand-edited settings file cannot send the audio elsewhere.
    pub fn build(provider: Resolved, model: &str) -> Result<Self, String> {
        let local_network = provider.kind == Kind::Local && provider.api_key.is_none();
        llm_providers::validate_endpoint(&provider.endpoint, local_network)
            .map_err(str::to_owned)?;
        let model = model.trim().to_owned();
        if model.is_empty() {
            return Err("The transcription model is not set".to_owned());
        }
        Ok(Self {
            model,
            base_url: provider.endpoint.trim_end_matches('/').to_owned(),
            api_key: provider.api_key,
        })
    }

    pub fn endpoint(&self) -> String {
        format!("{}/audio/transcriptions", self.base_url)
    }

    fn multipart(&self, bytes: Vec<u8>, file_name: String) -> reqwest::blocking::multipart::Form {
        let part = reqwest::blocking::multipart::Part::bytes(bytes).file_name(file_name);
        reqwest::blocking::multipart::Form::new()
            .text("model", self.model.clone())
            .part("file", part)
    }
}

/// Sends one part and returns its text. The key, the audio and the provider's
/// answer never appear in an error.
pub fn transcribe(request: &Request, path: &Path) -> Result<String, String> {
    let bytes =
        std::fs::read(path).map_err(|error| format!("Could not read the recording: {error}"))?;
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "call.ogg".to_owned());
    crate::proxy::https_ready();
    let client = reqwest::blocking::Client::builder()
        .timeout(TIMEOUT)
        .build()
        .map_err(|error| format!("Could not prepare the transcription request: {error}"))?;
    let mut post = client.post(request.endpoint());
    if let Some(key) = &request.api_key {
        post = post.bearer_auth(key.as_str());
    }
    let response = post
        .multipart(request.multipart(bytes, file_name))
        .send()
        .map_err(|error| format!("Transcription request failed: {}", error.without_url()))?;
    if !response.status().is_success() {
        return Err(format!(
            "Transcription failed with HTTP {}",
            response.status().as_u16()
        ));
    }
    let body = response
        .text()
        .map_err(|_| "The transcription response could not be read".to_owned())?;
    parse_response(&body)
}

/// The text of a provider's answer. A part with nobody speaking comes back
/// empty, which is no failure.
fn parse_response(body: &str) -> Result<String, String> {
    #[derive(serde::Deserialize)]
    struct Response {
        text: String,
    }
    serde_json::from_str::<Response>(body)
        .map(|response| response.text.trim().to_owned())
        .map_err(|_| "The transcription response was not understood".to_owned())
}

/// Removes the key this feature kept in the keyring before it used Settings >
/// Providers, whether or not it is there. Blocks on the keyring.
pub fn remove_legacy_key() -> Result<(), String> {
    #[cfg(target_os = "linux")]
    let store = zbus_secret_service_keyring_store::Store::new();
    #[cfg(target_os = "macos")]
    let store = apple_native_keyring_store::keychain::Store::new();
    #[cfg(windows)]
    let store = windows_native_keyring_store::Store::new();
    let store = store.map_err(|error| format!("Unlock your OS keyring: {error}"))?;
    let entry = store
        .build(SERVICE, LEGACY_KEY_IDENTITY, None)
        .map_err(|error| format!("The OS keyring could not open the key: {error}"))?;
    match entry.delete_credential() {
        Ok(()) | Err(keyring_core::Error::NoEntry) => Ok(()),
        Err(error) => Err(format!("Could not remove the key: {error}")),
    }
}

/// Removes the older key on a thread of its own, off the window's.
pub fn remove_legacy_key_in_background() {
    if cfg!(test) {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("call-transcription-legacy-key".into())
        .spawn(|| match remove_legacy_key() {
            Ok(()) => log::info!("[CALL] the older call transcription key is gone"),
            Err(error) => log::warn!("[CALL] the older call transcription key stays: {error}"),
        });
    if let Err(error) = spawned {
        log::warn!("[CALL] could not start removing the older key: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::call_transcription::Channels;
    use crate::llm_providers::{Provider, ProviderId};

    fn resolved(kind: Kind, endpoint: &str, key: Option<&str>) -> Resolved {
        Resolved {
            id: ProviderId::new(),
            name: "Test".into(),
            kind,
            endpoint: endpoint.into(),
            api_key: key.map(|key| Zeroizing::new(key.to_owned())),
        }
    }

    fn config(provider: Chosen) -> WorkerConfig {
        WorkerConfig {
            enabled: true,
            transcribe: true,
            folder: "/calls".into(),
            provider,
            model: "whisper-1".into(),
            channels: Channels::Mono,
        }
    }

    #[test]
    fn a_request_names_the_endpoint_and_hides_its_key() {
        let request = Request::build(
            resolved(Kind::Grok, "https://api.x.ai/v1/", Some("fixture-key")),
            "whisper-1",
        )
        .unwrap();
        assert_eq!(
            request.endpoint(),
            "https://api.x.ai/v1/audio/transcriptions"
        );
        assert!(!format!("{request:?}").contains("fixture-key"));
        let form = request.multipart(b"fixture".to_vec(), "part-01.ogg".into());
        assert!(!form.boundary().is_empty());
        assert!(Request::build(resolved(Kind::Grok, "https://api.x.ai/v1", None), " ").is_err());
    }

    #[test]
    fn a_request_goes_where_settings_providers_allows() {
        let build = |kind, endpoint, key| Request::build(resolved(kind, endpoint, key), "m");
        assert!(build(Kind::OpenAi, "https://api.openai.com/v1", Some("k")).is_ok());
        assert!(build(Kind::Local, "http://localhost:8000/v1", None).is_ok());
        assert!(build(Kind::Local, "http://whisper.lan:8000/v1", None).is_ok());
        // A key never crosses plain HTTP off this computer.
        assert!(build(Kind::Local, "http://whisper.lan:8000/v1", Some("k")).is_err());
        assert!(build(Kind::OpenAi, "http://example.com/v1", Some("k")).is_err());
        assert!(build(Kind::OpenAi, "https://user:k@example.com/v1", Some("k")).is_err());
    }

    #[test]
    fn without_a_provider_the_error_says_what_to_do() {
        assert_eq!(resolve(&config(Chosen::Nothing)).unwrap_err(), NO_PROVIDER);
        assert_eq!(
            resolve(&config(Chosen::Removed)).unwrap_err(),
            llm_providers::UNKNOWN
        );
    }

    #[test]
    fn a_chosen_provider_hands_out_its_key_for_its_endpoint_only() {
        llm_providers::keys::use_memory_store();
        let provider = Provider {
            id: ProviderId::new(),
            name: "Whisper".into(),
            kind: Kind::OpenAi,
            endpoint: "https://api.openai.com/v1".into(),
        };
        let chosen = config(Chosen::Provider(provider.clone()));
        assert_eq!(resolve(&chosen).unwrap_err(), llm_providers::NO_KEY);
        llm_providers::keys::save(&provider.id, &provider.origin(), "fixture-key").unwrap();
        let resolved = resolve(&chosen).unwrap();
        assert_eq!(resolved.endpoint, "https://api.openai.com/v1");
        assert_eq!(
            resolved.api_key.as_deref().map(String::as_str),
            Some("fixture-key")
        );
        let moved = Provider {
            endpoint: "https://gateway.example.com/v1".into(),
            ..provider.clone()
        };
        assert_eq!(
            resolve(&config(Chosen::Provider(moved))).unwrap_err(),
            llm_providers::KEY_ELSEWHERE
        );
        llm_providers::keys::delete(&provider.id).unwrap();
    }

    #[test]
    fn an_answer_gives_its_text_and_silence_is_no_failure() {
        assert_eq!(parse_response(r#"{"text":" Hello "}"#).unwrap(), "Hello");
        assert_eq!(parse_response(r#"{"text":""}"#).unwrap(), "");
        assert!(parse_response("not json").is_err());
    }
}
