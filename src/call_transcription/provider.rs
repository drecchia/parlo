//! The provider a recorded call is sent to, and its key.
//!
//! Adapted from `feat/remote-transcription`'s `transcribe.rs` (duplicated so
//! the two features stay independent branches): an OpenAI-compatible
//! `POST {base}/audio/transcriptions` with the audio as multipart, HTTPS only
//! (HTTP for loopback), and the key in the OS keyring under an identity of its
//! own, never in settings, a URL, an error or the log.

use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use keyring_core::api::CredentialStoreApi;
use zeroize::Zeroizing;

use super::WorkerConfig;

/// Keyring service shared with the archive key; the identities differ, so
/// neither entry can read or replace another.
const SERVICE: &str = "rocks.zapfast.ZapFast";
/// The identity of this feature's key, apart from the voice-message
/// transcription's (`transcription-api-key`).
const API_KEY_IDENTITY: &str = "call-transcription-api-key";
/// How long one part may take: ten minutes of speech is usually transcribed
/// in well under a minute, but a busy provider can be slow.
const TIMEOUT: Duration = Duration::from_secs(300);

/// A validated request: the endpoint and the model.
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    model: String,
    base_url: String,
}

impl Request {
    pub fn build(config: &WorkerConfig) -> Result<Self, String> {
        validate_base_url(&config.base_url)?;
        let model = config.model.trim().to_owned();
        if model.is_empty() {
            return Err("The transcription model is not set".to_owned());
        }
        Ok(Self {
            model,
            base_url: config.base_url.trim().trim_end_matches('/').to_owned(),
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
pub fn transcribe(request: &Request, path: &Path, api_key: &str) -> Result<String, String> {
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
    let response = client
        .post(request.endpoint())
        .bearer_auth(api_key)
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

/// Accepts HTTPS, or HTTP to a loopback address only. Credentials, queries
/// and fragments are refused, so a key cannot travel in a URL.
pub fn validate_base_url(url: &str) -> Result<(), String> {
    let url = url.trim();
    if url.is_empty() {
        return Err("The transcription URL is empty".to_owned());
    }
    let Some((scheme, rest)) = url.split_once("://") else {
        return Err("The transcription URL needs a scheme".to_owned());
    };
    if rest.contains(['@', '?', '#']) {
        return Err(
            "The transcription URL must not carry credentials, a query or a fragment".to_owned(),
        );
    }
    let host = rest.split('/').next().unwrap_or(rest);
    match scheme.to_ascii_lowercase().as_str() {
        "https" => Ok(()),
        "http" if is_loopback(host) => Ok(()),
        "http" => Err("HTTP is only allowed for a provider on this computer".to_owned()),
        other => Err(format!("Unsupported transcription URL scheme: {other}")),
    }
}

fn is_loopback(host: &str) -> bool {
    let host = match host.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or(rest),
        None => host.split(':').next().unwrap_or(host),
    };
    host == "localhost" || host == "::1" || host.starts_with("127.")
}

/// Saves the key and reads it back; an empty key removes it.
pub fn set_api_key(key: &str) -> Result<()> {
    let key = key.trim();
    if key.is_empty() {
        return clear_api_key();
    }
    let entry = keyring_entry()?;
    let secret = Zeroizing::new(key.to_owned());
    entry
        .set_secret(secret.as_bytes())
        .context("Could not save the key in the OS keyring")?;
    let saved = Zeroizing::new(
        entry
            .get_secret()
            .context("Could not verify the saved key")?,
    );
    ensure!(
        saved.as_slice() == secret.as_bytes(),
        "The OS keyring did not keep the key"
    );
    Ok(())
}

/// Removes the key, whether or not one was there.
pub fn clear_api_key() -> Result<()> {
    match keyring_entry()?.delete_credential() {
        Ok(()) | Err(keyring_core::Error::NoEntry) => Ok(()),
        Err(error) => Err(error).context("Could not remove the key"),
    }
}

/// The key, or `None` when none is saved.
pub fn api_key() -> Result<Option<Zeroizing<String>>> {
    match keyring_entry()?.get_secret() {
        Ok(secret) => {
            let secret = Zeroizing::new(secret);
            let text = std::str::from_utf8(&secret)
                .context("The key in the OS keyring is not text")?
                .to_owned();
            Ok(Some(Zeroizing::new(text)))
        }
        Err(keyring_core::Error::NoEntry) => Ok(None),
        Err(error) => Err(error).context("Unlock your OS keyring"),
    }
}

/// Whether a key is saved.
pub fn has_api_key() -> bool {
    if cfg!(test) {
        return false;
    }
    api_key().ok().flatten().is_some()
}

fn keyring_entry() -> Result<keyring_core::Entry> {
    #[cfg(target_os = "linux")]
    let store = zbus_secret_service_keyring_store::Store::new();
    #[cfg(target_os = "macos")]
    let store = apple_native_keyring_store::keychain::Store::new();
    #[cfg(windows)]
    let store = windows_native_keyring_store::Store::new();
    let store = store.context("Unlock your OS keyring")?;
    store
        .build(SERVICE, API_KEY_IDENTITY, None)
        .context("The OS keyring could not open the key")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::call_transcription::{Channels, Provider};

    fn config(base_url: &str, model: &str) -> WorkerConfig {
        WorkerConfig {
            enabled: true,
            transcribe: true,
            folder: "/calls".into(),
            provider: Provider::OpenAiCompatible,
            base_url: base_url.into(),
            model: model.into(),
            channels: Channels::Mono,
        }
    }

    #[test]
    fn urls_need_https_or_this_computer() {
        assert!(validate_base_url("https://api.openai.com/v1").is_ok());
        assert!(validate_base_url("http://localhost:8000/v1").is_ok());
        assert!(validate_base_url("http://127.0.0.1:9000").is_ok());
        assert!(validate_base_url("http://[::1]:9000").is_ok());
        assert!(validate_base_url("http://example.com/v1").is_err());
        assert!(validate_base_url("ftp://example.com").is_err());
        assert!(validate_base_url("example.com").is_err());
        assert!(validate_base_url("").is_err());
        assert!(validate_base_url("https://user:key@api.openai.com").is_err());
        assert!(validate_base_url("https://api.openai.com/v1?key=x").is_err());
    }

    #[test]
    fn a_request_names_the_endpoint() {
        let request = Request::build(&config(" https://api.x.ai/v1/ ", "whisper-1")).unwrap();
        assert_eq!(
            request.endpoint(),
            "https://api.x.ai/v1/audio/transcriptions"
        );
        assert!(Request::build(&config("https://api.x.ai/v1", " ")).is_err());
        assert!(Request::build(&config("http://example.com", "whisper-1")).is_err());
        let form = request.multipart(b"fixture".to_vec(), "part-01.ogg".into());
        assert!(!form.boundary().is_empty());
    }

    #[test]
    fn an_answer_gives_its_text_and_silence_is_no_failure() {
        assert_eq!(parse_response(r#"{"text":" Hello "}"#).unwrap(), "Hello");
        assert_eq!(parse_response(r#"{"text":""}"#).unwrap(), "");
        assert!(parse_response("not json").is_err());
    }
}
