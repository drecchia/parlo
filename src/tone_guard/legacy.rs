//! Parlo (fork): the endpoints and keys an earlier build of the tone guard
//! kept itself, moved once to Settings > Providers (#127).
//!
//! That build kept the classifier's endpoint (`base_url`, empty for
//! OpenRouter) and a rewriting endpoint (`rewrite_base_url`, empty for the
//! classifier's) in the settings file, and a key for each in the OS keyring
//! (`tone-guard-api-key`, `tone-guard-rewrite-api-key`), stored with the
//! origin it was saved for. Moving them:
//!
//! 1. the window makes a [`Plan`] from the settings ([`plan`]): the
//!    endpoints, the providers already in Settings > Providers and the names
//!    a new provider would take;
//! 2. the worker runs it on a blocking task ([`run`]): an endpoint a
//!    provider already has takes that provider as it is; another one, with a
//!    key saved for it, becomes a new provider (OpenRouter, OpenAI, Grok or
//!    Gemini by its address, else Local or OpenAI-compatible) whose key is
//!    saved under the provider's own keyring entry
//!    ([`crate::llm_providers::keys`]); an endpoint without a usable key
//!    moves nowhere, and the user picks a provider;
//! 3. the window files what [`Moved`] says (the new providers, the ones
//!    chosen) and drops the old endpoints from the settings;
//! 4. then the worker deletes the old keys ([`drop_keys`]), so that a key is
//!    never left only in the old entry nor lost before its new place is
//!    filed.
//!
//! A key that cannot be moved (a locked keyring) leaves everything as it
//! was, and moving is tried again at the next start. A setup that never had
//! the guard configured is not read at all: the keyring is not asked.
//! Neither a key nor an endpoint is logged.

use crate::llm_providers::{self as providers, Kind, Provider, ProviderId};

use super::{DEFAULT_BASE_URL, Settings};

/// The keyring service the earlier build used.
#[cfg(not(test))]
const SERVICE: &str = "rocks.zapfast.ZapFast";
/// The earlier build's keyring entries: the classifier's key, and the
/// rewriting endpoint's.
const CLASSIFIER_KEY: &str = "tone-guard-api-key";
const REWRITE_KEY: &str = "tone-guard-rewrite-api-key";

/// What the earlier build's keys could not do, word for word.
pub const MOVE_FAILED: &str =
    "The tone guard's earlier endpoint could not be moved to Settings > Providers";

/// Where a move stands, for Settings; never saved.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Idle,
    /// Asked of this account's runtime. A move whose account went away is
    /// never answered, so it no longer counts.
    Running(crate::model::AccountId),
    /// It failed, with why; tried again at the next start.
    Failed(String),
}

/// What the window asks the worker to move.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    /// The classifier's endpoint.
    pub classifier: String,
    /// A rewriting endpoint of its own, `None` for the classifier's.
    pub rewrite: Option<String>,
    /// The providers already in Settings > Providers.
    pub providers: Vec<Provider>,
    /// The names new providers take for the classifier and the rewriting
    /// model, unique among `providers` and each other.
    pub names: [String; 2],
}

/// Where the earlier build's endpoints went.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Moved {
    /// The classifier's provider, `None` when its endpoint had no key to
    /// move.
    pub classifier: Option<ProviderId>,
    /// The rewriting model's provider, `None` for the classifier's.
    pub rewrite: Option<ProviderId>,
    /// The providers made, to file in Settings > Providers.
    pub created: Vec<Provider>,
    /// Why a key could not be moved: nothing changes then.
    pub error: Option<String>,
}

/// Whether the settings still hold an earlier build's endpoints.
pub fn pending(settings: &Settings) -> bool {
    settings.legacy_base_url.is_some() || settings.legacy_rewrite_base_url.is_some()
}

/// The endpoints to move, or `None` when there is nothing to read: the
/// guard was never set up, so the earlier build never asked for a key, and
/// the keyring is left alone. `name` and `rewrite_name` are the names new
/// providers would take, in the reader's language.
pub fn plan(
    settings: &Settings,
    existing: &[Provider],
    name: &str,
    rewrite_name: &str,
) -> Option<Plan> {
    let filled = |value: &Option<String>| {
        value
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    let classifier = filled(&settings.legacy_base_url);
    let rewrite = filled(&settings.legacy_rewrite_base_url);
    let configured = settings.enabled
        || !settings.scenario.trim().is_empty()
        || settings.compiled.is_some()
        || classifier.is_some()
        || rewrite.is_some();
    if !configured {
        return None;
    }
    let first = unique(name, existing, &[]);
    let second = unique(rewrite_name, existing, &[&first]);
    Some(Plan {
        classifier: providers::normalize_endpoint(
            classifier.as_deref().unwrap_or(DEFAULT_BASE_URL),
        ),
        rewrite: rewrite.map(|url| providers::normalize_endpoint(&url)),
        providers: existing.to_vec(),
        names: [first, second],
    })
}

/// `name`, or `name (2)`, `name (3)`… when a provider or `taken` has it
/// (case and accents ignored, as Settings > Providers compares them).
fn unique(name: &str, existing: &[Provider], taken: &[&str]) -> String {
    let used = |candidate: &str| {
        let key = crate::util::search_key(candidate);
        existing
            .iter()
            .any(|provider| crate::util::search_key(provider.name.trim()) == key)
            || taken
                .iter()
                .any(|other| crate::util::search_key(other) == key)
    };
    let mut candidate = name.to_owned();
    let mut next = 2;
    while used(&candidate) {
        candidate = format!("{name} ({next})");
        next += 1;
    }
    candidate
}

/// The kind whose usual address is on `endpoint`'s origin, else Local or
/// OpenAI-compatible.
fn kind_for(endpoint: &str) -> Kind {
    let origin = providers::origin(endpoint);
    Kind::ALL
        .into_iter()
        .filter(|kind| *kind != Kind::Local)
        .find(|kind| providers::origin(kind.default_endpoint()) == origin)
        .unwrap_or(Kind::Local)
}

/// The provider already on `endpoint`.
fn same_endpoint<'a>(list: &'a [Provider], endpoint: &str) -> Option<&'a Provider> {
    list.iter().find(|provider| {
        providers::normalize_endpoint(&provider.endpoint).eq_ignore_ascii_case(endpoint)
    })
}

/// Runs a plan: reads the earlier build's keys and saves those that move
/// under their new providers. Blocks on the keyring: never call it on the
/// window's thread. The old keys stay until [`drop_keys`].
pub fn run(plan: Plan) -> Moved {
    let mut list = plan.providers.clone();
    let mut moved = Moved::default();
    let targets = [
        (
            Some(plan.classifier.clone()),
            CLASSIFIER_KEY,
            &plan.names[0],
        ),
        (plan.rewrite.clone(), REWRITE_KEY, &plan.names[1]),
    ];
    for (index, (endpoint, entry, name)) in targets.into_iter().enumerate() {
        let Some(endpoint) = endpoint else {
            continue;
        };
        let chosen = match same_endpoint(&list, &endpoint) {
            Some(provider) => Some(provider.id.clone()),
            None => match read(entry) {
                Ok(Some((origin, key))) if origin == providers::origin(&endpoint) => {
                    let provider = Provider {
                        id: ProviderId::new(),
                        name: name.clone(),
                        kind: kind_for(&endpoint),
                        endpoint: endpoint.clone(),
                    };
                    if let Err(error) = providers::keys::save(&provider.id, &origin, key.as_str()) {
                        return Moved {
                            error: Some(error.to_owned()),
                            ..Moved::default()
                        };
                    }
                    list.push(provider.clone());
                    moved.created.push(provider.clone());
                    Some(provider.id)
                }
                // No key, or one for another endpoint: it never worked
                // there, and the user picks a provider.
                Ok(_) => None,
                Err(error) => {
                    // A key already saved under a new provider is dropped:
                    // nothing is filed, and the next start moves it again.
                    for provider in &moved.created {
                        let _ = providers::keys::delete(&provider.id);
                    }
                    return Moved {
                        error: Some(error),
                        ..Moved::default()
                    };
                }
            },
        };
        if index == 0 {
            moved.classifier = chosen;
        } else {
            moved.rewrite = chosen;
        }
    }
    log::info!(
        "tone guard: the earlier endpoints moved to {} new provider(s)",
        moved.created.len()
    );
    moved
}

/// Deletes the earlier build's keys. Blocks on the keyring.
pub fn drop_keys() -> Result<(), String> {
    for entry in [CLASSIFIER_KEY, REWRITE_KEY] {
        store::delete(entry)?;
    }
    Ok(())
}

/// The earlier build's key in `entry`, with the origin it was saved for.
fn read(entry: &str) -> Result<Option<(String, zeroize::Zeroizing<String>)>, String> {
    let Some(secret) = store::get(entry)? else {
        return Ok(None);
    };
    // A key that is not text cannot be moved; the user enters it again.
    let Ok(text) = std::str::from_utf8(&secret) else {
        return Ok(None);
    };
    let (origin, key) = text.split_once('\n').unwrap_or(("", text));
    let key = key.trim();
    if key.is_empty() {
        return Ok(None);
    }
    Ok(Some((
        origin.to_owned(),
        zeroize::Zeroizing::new(key.to_owned()),
    )))
}

/// The OS keyring, as the earlier build reached it.
#[cfg(not(test))]
mod store {
    use keyring_core::api::CredentialStoreApi;
    use zeroize::Zeroizing;

    use super::SERVICE;

    const LOCKED: &str = crate::llm_providers::keys::LOCKED;

    fn entry(account: &str) -> Result<keyring_core::Entry, String> {
        #[cfg(target_os = "linux")]
        let store = zbus_secret_service_keyring_store::Store::new();
        #[cfg(target_os = "macos")]
        let store = apple_native_keyring_store::keychain::Store::new();
        #[cfg(windows)]
        let store = windows_native_keyring_store::Store::new();
        let store = store.map_err(|_| LOCKED.to_owned())?;
        store
            .build(SERVICE, account, None)
            .map_err(|_| LOCKED.to_owned())
    }

    pub fn get(account: &str) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
        match entry(account)?.get_secret() {
            Ok(secret) => Ok(Some(Zeroizing::new(secret))),
            Err(keyring_core::Error::NoEntry) => Ok(None),
            Err(_) => Err(LOCKED.to_owned()),
        }
    }

    pub fn delete(account: &str) -> Result<(), String> {
        match entry(account)?.delete_credential() {
            Ok(()) | Err(keyring_core::Error::NoEntry) => Ok(()),
            Err(_) => Err(crate::llm_providers::keys::REMOVE_FAILED.to_owned()),
        }
    }
}

/// Keys in memory, for tests: the OS keyring is never touched.
#[cfg(test)]
mod store {
    use std::cell::RefCell;
    use std::collections::HashMap;

    use zeroize::Zeroizing;

    thread_local! {
        static KEYS: RefCell<HashMap<String, Vec<u8>>> = RefCell::default();
        static LOCKED: RefCell<bool> = const { RefCell::new(false) };
    }

    pub fn set(account: &str, secret: &str) {
        KEYS.with(|keys| keys.borrow_mut().insert(account.into(), secret.into()));
    }

    pub fn lock(locked: bool) {
        LOCKED.with(|flag| *flag.borrow_mut() = locked);
    }

    fn check() -> Result<(), String> {
        match LOCKED.with(|flag| *flag.borrow()) {
            true => Err(crate::llm_providers::keys::LOCKED.to_owned()),
            false => Ok(()),
        }
    }

    pub fn get(account: &str) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
        check()?;
        Ok(KEYS.with(|keys| keys.borrow().get(account).cloned().map(Zeroizing::new)))
    }

    pub fn delete(account: &str) -> Result<(), String> {
        check()?;
        KEYS.with(|keys| keys.borrow_mut().remove(account));
        Ok(())
    }

    pub fn has(account: &str) -> bool {
        KEYS.with(|keys| keys.borrow().contains_key(account))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn earlier(base_url: &str, rewrite: &str) -> Settings {
        serde_json::from_value(serde_json::json!({
            "enabled": true,
            "scenario": "formal",
            "base_url": base_url,
            "rewrite_base_url": rewrite,
        }))
        .unwrap()
    }

    fn names() -> (&'static str, &'static str) {
        ("Tone guard", "Tone guard (rewriting)")
    }

    #[test]
    fn an_earlier_setup_is_read_and_never_written_back() {
        let settings = earlier("", "");
        assert!(pending(&settings));
        let json = serde_json::to_value(Settings {
            legacy_base_url: None,
            legacy_rewrite_base_url: None,
            ..settings
        })
        .unwrap();
        assert!(json.get("base_url").is_none() && json.get("rewrite_base_url").is_none());
        assert!(!pending(&Settings::default()));
        let fresh: Settings = serde_json::from_str("{}").unwrap();
        assert!(!pending(&fresh));
    }

    #[test]
    fn a_guard_never_set_up_is_not_read() {
        let settings: Settings =
            serde_json::from_str(r#"{"base_url": "", "rewrite_base_url": ""}"#).unwrap();
        assert!(pending(&settings));
        let (name, rewrite) = names();
        assert_eq!(plan(&settings, &[], name, rewrite), None);
    }

    #[test]
    fn the_default_endpoint_and_its_key_become_an_openrouter_provider() {
        store::set(CLASSIFIER_KEY, "https://openrouter.ai\nsk-or-1");
        let (name, rewrite) = names();
        let plan = plan(&earlier("", ""), &[], name, rewrite).unwrap();
        assert_eq!(plan.classifier, "https://openrouter.ai/api/v1");
        assert_eq!(plan.rewrite, None);
        let moved = run(plan);
        assert_eq!(moved.error, None);
        assert_eq!(moved.created.len(), 1);
        let provider = &moved.created[0];
        assert_eq!(provider.name, "Tone guard");
        assert_eq!(provider.kind, Kind::OpenRouter);
        assert_eq!(provider.endpoint, "https://openrouter.ai/api/v1");
        assert_eq!(moved.classifier.as_ref(), Some(&provider.id));
        assert_eq!(moved.rewrite, None);
        let saved = providers::keys::read(&provider.id).unwrap().unwrap();
        assert_eq!(saved.origin, "https://openrouter.ai");
        assert_eq!(saved.key.as_str(), "sk-or-1");
        assert!(!format!("{moved:?}").contains("sk-or-1"));
        // The old key stays until what it moved to is filed.
        assert!(store::has(CLASSIFIER_KEY));
        drop_keys().unwrap();
        assert!(!store::has(CLASSIFIER_KEY));
    }

    #[test]
    fn an_endpoint_a_provider_has_takes_that_provider() {
        let existing = providers::demo_providers();
        let ours = existing
            .iter()
            .find(|provider| provider.kind == Kind::OpenRouter)
            .unwrap()
            .clone();
        store::set(CLASSIFIER_KEY, "https://openrouter.ai\nsk-or-1");
        store::set(REWRITE_KEY, "https://rewrite.example\nsk-rw");
        let (name, rewrite) = names();
        let settings = earlier(&format!("{}/", ours.endpoint), "https://rewrite.example/v1");
        let moved = run(plan(&settings, &existing, name, rewrite).unwrap());
        assert_eq!(moved.classifier, Some(ours.id));
        assert_eq!(moved.created.len(), 1, "only the rewriting endpoint is new");
        let made = &moved.created[0];
        assert_eq!(made.kind, Kind::Local);
        assert_eq!(made.endpoint, "https://rewrite.example/v1");
        assert_eq!(moved.rewrite.as_ref(), Some(&made.id));
    }

    #[test]
    fn an_endpoint_without_a_usable_key_moves_nowhere() {
        // A key saved for another endpoint never worked there.
        store::set(CLASSIFIER_KEY, "https://elsewhere.example\nsk");
        let (name, rewrite) = names();
        let moved = run(plan(
            &earlier("https://api.openai.com/v1", ""),
            &[],
            name,
            rewrite,
        )
        .unwrap());
        assert_eq!(moved, Moved::default());
        store::delete(CLASSIFIER_KEY).unwrap();
        let moved = run(plan(&earlier("", ""), &[], name, rewrite).unwrap());
        assert_eq!(moved, Moved::default());
    }

    #[test]
    fn a_locked_keyring_moves_nothing_and_keeps_the_old_keys() {
        store::set(CLASSIFIER_KEY, "https://openrouter.ai\nsk-or-1");
        store::lock(true);
        let (name, rewrite) = names();
        let moved = run(plan(&earlier("", ""), &[], name, rewrite).unwrap());
        assert!(moved.error.is_some() && moved.created.is_empty());
        assert!(drop_keys().is_err());
        store::lock(false);
        assert!(store::has(CLASSIFIER_KEY));
    }

    #[test]
    fn new_names_are_unique() {
        let mut existing = providers::demo_providers();
        existing[0].name = "Tone Guard".into();
        let (name, rewrite) = names();
        let plan = plan(&earlier("", ""), &existing, name, rewrite).unwrap();
        assert_eq!(plan.names[0], "Tone guard (2)");
        assert_eq!(plan.names[1], "Tone guard (rewriting)");
        assert_eq!(unique("Tone guard", &[], &["tone guard"]), "Tone guard (2)");
    }
}
