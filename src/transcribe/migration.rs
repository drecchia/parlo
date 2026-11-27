//! Parlo (fork): moving transcription onto Settings > Providers (#125).
//!
//! Before #125 transcription had a provider, an endpoint and an API key of
//! its own: `transcription_provider` and `transcription_base_url` in the
//! settings file, and the key in the OS keyring under ZapFast's service with
//! the identity `transcription-api-key`. Now it names one of the providers
//! in Settings > Providers ([`crate::llm_providers`]) and keeps only its
//! model.
//!
//! At the first start after the change ([`apply`]):
//!
//! - when the old configuration named a provider, and exactly one provider
//!   in Settings > Providers has the same endpoint, transcription uses it,
//!   so nothing changes for the reader (that provider has its own key);
//! - otherwise no provider is chosen, and Settings > Transcription says why
//!   and asks for one ([`Pending::choose_provider`]) until one is chosen;
//! - the old key is deleted from the keyring on a thread of its own
//!   ([`remove_legacy_key_in_background`]); until that succeeds,
//!   [`Pending::legacy_key`] stays set and each start tries again.
//!
//! The old key is never read, moved or logged: only deleted. The model and
//! the automatic transcription switch are kept as they were.

use std::sync::{Mutex, OnceLock, PoisonError};

use serde::{Deserialize, Serialize};

use crate::llm_providers::{self, Kind, ProviderId};
use crate::settings::Settings;

/// What is left of the migration, kept in the settings file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Pending {
    /// The old API key may still be in the OS keyring.
    pub legacy_key: bool,
    /// The old configuration matched no provider: Settings asks for one.
    pub choose_provider: bool,
}

/// The old configuration's endpoint: the one typed, else its provider's.
fn legacy_endpoint(provider: &str, base_url: Option<&str>) -> Option<String> {
    let typed = base_url.map(str::trim).filter(|url| !url.is_empty());
    let default = match provider {
        "openai" => Kind::OpenAi.default_endpoint(),
        "grok" => Kind::Grok.default_endpoint(),
        "gemini" => Kind::Gemini.default_endpoint(),
        _ => return None,
    };
    Some(typed.unwrap_or(default).to_owned())
}

/// The one provider in Settings > Providers with `endpoint`, if exactly one.
fn matching(settings: &Settings, endpoint: &str) -> Option<ProviderId> {
    let endpoint = llm_providers::normalize_endpoint(endpoint).to_ascii_lowercase();
    let mut found = llm_providers::list(settings).iter().filter(|provider| {
        llm_providers::normalize_endpoint(&provider.endpoint).to_ascii_lowercase() == endpoint
    });
    let first = found.next()?;
    found.next().is_none().then(|| first.id.clone())
}

/// Moves an old configuration over, once: the old fields are read here and
/// never written again. Returns whether the settings changed.
pub fn apply(settings: &mut Settings) -> bool {
    let provider = settings.transcription_legacy_provider.take();
    let base_url = settings.transcription_legacy_base_url.take();
    if provider.is_none() && base_url.is_none() {
        return false;
    }
    // A key could have been saved under any provider, even one turned off
    // since.
    settings.transcription_migration.legacy_key = true;
    let endpoint = provider
        .as_deref()
        .and_then(|provider| legacy_endpoint(provider, base_url.as_deref()));
    if let Some(endpoint) = endpoint
        && settings.transcription_llm_provider.is_none()
    {
        match matching(settings, &endpoint) {
            Some(id) => settings.transcription_llm_provider = Some(id),
            None => settings.transcription_migration.choose_provider = true,
        }
    }
    true
}

/// A provider was chosen: Settings stops asking. Returns whether the
/// settings changed.
pub fn provider_chosen(settings: &mut Settings) -> bool {
    let asked = settings.transcription_migration.choose_provider;
    settings.transcription_migration.choose_provider = false;
    asked
}

/// Where the old key's removal stands in this run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cleanup {
    /// Not started in this run.
    Idle,
    Running,
    /// The old key is gone, or was never there.
    Done,
    /// The keyring refused; the message is English, for
    /// [`super::i18n::error_text`].
    Failed(&'static str),
}

fn cleanup_state() -> &'static Mutex<Cleanup> {
    static STATE: OnceLock<Mutex<Cleanup>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(Cleanup::Idle))
}

/// Where the old key's removal stands. Never touches the keyring.
pub fn cleanup() -> Cleanup {
    *cleanup_state()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

fn set_cleanup(state: Cleanup) {
    *cleanup_state()
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = state;
}

pub const LEGACY_KEY_FAILED: &str =
    "The old transcription API key could not be removed from the OS keyring.";

/// Deletes the old key on a thread of its own, then wakes the window. Does
/// nothing while a removal runs or once one succeeded.
pub fn remove_legacy_key_in_background(wake: impl Fn() + Send + 'static) {
    {
        let mut state = cleanup_state()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if matches!(*state, Cleanup::Running | Cleanup::Done) {
            return;
        }
        *state = Cleanup::Running;
    }
    let spawned = std::thread::Builder::new()
        .name("transcription-legacy-key".into())
        .spawn(move || {
            match delete_legacy_key() {
                Ok(()) => set_cleanup(Cleanup::Done),
                Err(error) => {
                    // The error names the keyring's failure, never a key.
                    log::warn!("could not remove the old transcription API key: {error}");
                    set_cleanup(Cleanup::Failed(LEGACY_KEY_FAILED));
                }
            }
            wake();
        });
    if spawned.is_err() {
        set_cleanup(Cleanup::Failed(LEGACY_KEY_FAILED));
    }
}

/// Clears [`Pending::legacy_key`] once the old key is gone. Returns whether
/// the settings changed.
pub fn settle(settings: &mut Settings) -> bool {
    if settings.transcription_migration.legacy_key && cleanup() == Cleanup::Done {
        settings.transcription_migration.legacy_key = false;
        return true;
    }
    false
}

/// Keyring service and identity of the old key, as #92 saved it.
const SERVICE: &str = "rocks.zapfast.ZapFast";
const LEGACY_IDENTITY: &str = "transcription-api-key";

/// Removes the old key, tolerating an entry already gone. Blocks.
fn delete_legacy_key() -> Result<(), String> {
    use keyring_core::api::CredentialStoreApi;
    #[cfg(target_os = "linux")]
    let store = zbus_secret_service_keyring_store::Store::new();
    #[cfg(target_os = "macos")]
    let store = apple_native_keyring_store::keychain::Store::new();
    #[cfg(windows)]
    let store = windows_native_keyring_store::Store::new();
    let store = store.map_err(|error| error.to_string())?;
    let entry = store
        .build(SERVICE, LEGACY_IDENTITY, None)
        .map_err(|error| error.to_string())?;
    match entry.delete_credential() {
        Ok(()) | Err(keyring_core::Error::NoEntry) => Ok(()),
        Err(error) => Err(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm_providers::Provider;

    fn provider(kind: Kind, endpoint: &str) -> Provider {
        Provider {
            id: ProviderId::new(),
            name: format!("{kind:?}"),
            kind,
            endpoint: endpoint.into(),
        }
    }

    fn legacy(json: &str) -> Settings {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn settings_without_the_old_fields_need_nothing() {
        let mut settings = Settings::default();
        assert!(!apply(&mut settings));
        assert_eq!(settings.transcription_migration, Pending::default());
        let mut settings = legacy("{}");
        assert!(!apply(&mut settings));
    }

    #[test]
    fn the_old_provider_is_matched_by_its_endpoint() {
        let mut settings = legacy(
            r#"{"transcription_provider":"grok","transcription_base_url":"","transcription_model":"whisper-large","transcription_auto":true}"#,
        );
        let grok = provider(Kind::Grok, "https://api.x.ai/v1/");
        settings
            .llm_providers
            .push(provider(Kind::OpenAi, "https://api.openai.com/v1"));
        settings.llm_providers.push(grok.clone());
        assert!(apply(&mut settings));
        assert_eq!(settings.transcription_llm_provider, Some(grok.id));
        assert!(!settings.transcription_migration.choose_provider);
        assert!(settings.transcription_migration.legacy_key);
        // The model and the switch are kept.
        assert_eq!(settings.transcription_model, "whisper-large");
        assert!(settings.transcription_auto);
        // Once only: the old fields are gone and never written back.
        assert!(!apply(&mut settings));
        let saved = serde_json::to_string(&settings).unwrap();
        assert!(!saved.contains("\"transcription_provider\""));
        assert!(!saved.contains("transcription_base_url"));
        assert!(saved.contains("transcription_llm_provider"));
    }

    #[test]
    fn a_typed_endpoint_is_matched_too() {
        let mut settings = legacy(
            r#"{"transcription_provider":"openai","transcription_base_url":" http://localhost:8000/v1 "}"#,
        );
        let local = provider(Kind::Local, "http://localhost:8000/v1");
        settings.llm_providers.push(local.clone());
        settings
            .llm_providers
            .push(provider(Kind::OpenAi, "https://api.openai.com/v1"));
        apply(&mut settings);
        assert_eq!(settings.transcription_llm_provider, Some(local.id));
    }

    #[test]
    fn no_match_or_several_ask_for_a_provider() {
        let mut settings = legacy(r#"{"transcription_provider":"gemini"}"#);
        settings
            .llm_providers
            .push(provider(Kind::OpenAi, "https://api.openai.com/v1"));
        apply(&mut settings);
        assert_eq!(settings.transcription_llm_provider, None);
        assert!(settings.transcription_migration.choose_provider);
        assert!(provider_chosen(&mut settings));
        assert!(!settings.transcription_migration.choose_provider);
        assert!(!provider_chosen(&mut settings));

        let mut settings = legacy(r#"{"transcription_provider":"openai"}"#);
        settings
            .llm_providers
            .push(provider(Kind::OpenAi, "https://api.openai.com/v1"));
        settings
            .llm_providers
            .push(provider(Kind::OpenAi, "https://api.openai.com/v1"));
        apply(&mut settings);
        assert_eq!(settings.transcription_llm_provider, None, "ambiguous");
        assert!(settings.transcription_migration.choose_provider);
    }

    #[test]
    fn a_feature_left_off_only_loses_its_old_key() {
        let mut settings =
            legacy(r#"{"transcription_provider":"none","transcription_base_url":""}"#);
        assert!(apply(&mut settings));
        assert_eq!(settings.transcription_llm_provider, None);
        assert_eq!(
            settings.transcription_migration,
            Pending {
                legacy_key: true,
                choose_provider: false
            }
        );
        // The pending removal survives a restart until it succeeds.
        let saved = serde_json::to_string(&settings).unwrap();
        let loaded: Settings = serde_json::from_str(&saved).unwrap();
        assert!(loaded.transcription_migration.legacy_key);
    }

    #[test]
    fn the_flag_clears_only_once_the_key_is_gone() {
        let mut settings = Settings::default();
        settings.transcription_migration.legacy_key = true;
        set_cleanup(Cleanup::Failed(LEGACY_KEY_FAILED));
        assert!(!settle(&mut settings));
        assert!(settings.transcription_migration.legacy_key);
        set_cleanup(Cleanup::Done);
        assert!(settle(&mut settings));
        assert!(!settings.transcription_migration.legacy_key);
        set_cleanup(Cleanup::Idle);
    }
}
