//! Parlo (fork): the language model providers registered once, in Settings >
//! Providers, for the fork's features to share.
//!
//! A provider is a name the user picks it by, a [`Kind`], an endpoint (the
//! base URL of an OpenAI-compatible API) and an API key. The first three live
//! in the settings file ([`crate::settings::Settings::llm_providers`]); the key
//! lives only in the OS keyring ([`keys`]), stored with the origin (scheme,
//! host and port) of the endpoint it was saved for, and is handed out only
//! for that origin. Changing a provider's endpoint to another origin
//! therefore asks for the key again: the old key is never sent to the new
//! address.
//!
//! # For features
//!
//! A feature that needs a language model keeps the [`ProviderId`] the user
//! chose and asks this module for the rest:
//!
//! - [`list`] gives every provider in the order Settings shows them, to fill
//!   a picker (`provider.name`, `provider.kind.label()`);
//! - [`find`] gives one provider by id, `None` once the user removed it;
//! - [`resolve`] (or [`resolve_provider`] with a copy of the provider, off the
//!   window's thread) gives a [`Resolved`]: the endpoint and the key, ready
//!   for `POST {endpoint}/chat/completions` with
//!   `Authorization: Bearer {key}`. It reads the keyring, so it blocks: call
//!   it on a worker or a blocking task, never while drawing.
//!
//! A [`Resolved`] keeps its key in a [`Zeroizing`] string and leaves it out of
//! `Debug`. Send it only in the `Authorization` header of a request to
//! [`Resolved::endpoint`], and never log it.
//!
//! The features that carry their own endpoint and key today
//! (`feat/remote-transcription`, `feat/call-transcription`, `feat/translation`,
//! `feat/tone-guard`) do not read these providers yet.

pub mod i18n;
pub mod keys;

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::settings::Settings;

/// Which service a provider is. Every kind speaks OpenAI's API at its
/// endpoint; the kind names it and offers its usual address.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    #[default]
    OpenAi,
    OpenRouter,
    Grok,
    Gemini,
    /// A server on this computer or the network (Ollama, LM Studio, vLLM),
    /// or any other OpenAI-compatible service.
    Local,
}

impl Kind {
    /// Every kind, in the order the type picker lists them.
    pub const ALL: [Kind; 5] = [
        Kind::OpenAi,
        Kind::OpenRouter,
        Kind::Grok,
        Kind::Gemini,
        Kind::Local,
    ];

    /// The kind's name in English. Product names stay as they are in every
    /// language; [`Kind::Local`]'s goes through [`i18n::gettext`].
    pub fn label(self) -> &'static str {
        match self {
            Kind::OpenAi => "OpenAI",
            Kind::OpenRouter => "OpenRouter",
            Kind::Grok => "Grok (xAI)",
            Kind::Gemini => "Gemini",
            Kind::Local => "Local or OpenAI-compatible",
        }
    }

    /// The service's OpenAI-compatible base URL, offered when the kind is
    /// chosen. A local server's is Ollama's.
    pub fn default_endpoint(self) -> &'static str {
        match self {
            Kind::OpenAi => "https://api.openai.com/v1",
            Kind::OpenRouter => "https://openrouter.ai/api/v1",
            Kind::Grok => "https://api.x.ai/v1",
            Kind::Gemini => "https://generativelanguage.googleapis.com/v1beta/openai",
            Kind::Local => "http://localhost:11434/v1",
        }
    }

    /// Whether the service needs an API key. A local server often has none.
    pub fn needs_key(self) -> bool {
        self != Kind::Local
    }
}

/// A provider's identity, stable across renames and endpoint changes: what
/// a feature keeps to find its provider again. Random, so a provider removed
/// and added again under the same name is another provider.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ProviderId(String);

impl ProviderId {
    /// A new random id.
    pub fn new() -> Self {
        let mut bytes = [0u8; 8];
        // Without randomness, the time keeps ids apart on this computer.
        if getrandom::fill(&mut bytes).is_err() {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos() as u64)
                .unwrap_or_default();
            bytes = nanos.to_le_bytes();
        }
        Self(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Default for ProviderId {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Display for ProviderId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// A provider as the settings file keeps it: everything but the key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Provider {
    pub id: ProviderId,
    /// What the user calls it, unique among the providers.
    pub name: String,
    pub kind: Kind,
    /// The OpenAI-compatible base URL, without a trailing slash.
    pub endpoint: String,
}

impl Default for Provider {
    fn default() -> Self {
        Self {
            id: ProviderId::new(),
            name: String::new(),
            kind: Kind::default(),
            endpoint: Kind::default().default_endpoint().to_owned(),
        }
    }
}

impl Provider {
    /// The origin its key is saved for ([`origin`]).
    pub fn origin(&self) -> String {
        origin(&self.endpoint)
    }
}

/// Every provider, in the order Settings shows them.
pub fn list(settings: &Settings) -> &[Provider] {
    &settings.llm_providers
}

/// The provider with `id`, `None` once it was removed.
pub fn find<'a>(settings: &'a Settings, id: &ProviderId) -> Option<&'a Provider> {
    settings
        .llm_providers
        .iter()
        .find(|provider| provider.id == *id)
}

/// A provider ready to be asked: its endpoint and the key saved for it.
#[derive(Clone)]
pub struct Resolved {
    pub id: ProviderId,
    pub name: String,
    pub kind: Kind,
    /// The OpenAI-compatible base URL, without a trailing slash.
    pub endpoint: String,
    /// The key saved for this endpoint's origin; `None` for a local server
    /// saved without one.
    pub api_key: Option<Zeroizing<String>>,
}

impl std::fmt::Debug for Resolved {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Resolved")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("kind", &self.kind)
            .field("endpoint", &self.endpoint)
            .field("api_key", &self.api_key.as_ref().map(|_| "<hidden>"))
            .finish()
    }
}

/// Why a provider could not be resolved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResolveError {
    /// No provider has this id: it was removed.
    Unknown,
    /// The provider needs a key and none is saved.
    NoKey,
    /// The saved key belongs to another endpoint: the endpoint changed and
    /// the key was not entered again.
    KeyForOtherEndpoint,
    /// The keyring could not be read (locked, or unavailable); the message
    /// is one of [`keys`]' errors, in English.
    Keyring(String),
}

impl ResolveError {
    /// The error in English, for [`i18n::error_text`].
    pub fn message(&self) -> &str {
        match self {
            ResolveError::Unknown => UNKNOWN,
            ResolveError::NoKey => NO_KEY,
            ResolveError::KeyForOtherEndpoint => KEY_ELSEWHERE,
            ResolveError::Keyring(error) => error,
        }
    }
}

impl std::fmt::Display for ResolveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for ResolveError {}

pub const UNKNOWN: &str = "This provider was removed. Choose another in Settings.";
pub const NO_KEY: &str = "No API key is saved for this provider. Add it in Settings > Providers.";
pub const KEY_ELSEWHERE: &str = "The provider's endpoint changed after its API key was saved. Enter the key again in Settings > Providers.";

/// The provider with `id`, with its key. Blocks on the keyring: never call
/// it on the window's thread.
pub fn resolve(settings: &Settings, id: &ProviderId) -> Result<Resolved, ResolveError> {
    let provider = find(settings, id).ok_or(ResolveError::Unknown)?;
    resolve_provider(provider)
}

/// [`resolve`] for a provider already looked up, for a feature that took a
/// copy of it to another thread. Blocks on the keyring.
pub fn resolve_provider(provider: &Provider) -> Result<Resolved, ResolveError> {
    let saved = keys::read(&provider.id).map_err(ResolveError::Keyring)?;
    let api_key = match saved {
        Some(saved) if saved.origin == provider.origin() => Some(saved.key),
        Some(_) => return Err(ResolveError::KeyForOtherEndpoint),
        None if provider.kind.needs_key() => return Err(ResolveError::NoKey),
        None => None,
    };
    Ok(Resolved {
        id: provider.id.clone(),
        name: provider.name.clone(),
        kind: provider.kind,
        endpoint: normalize_endpoint(&provider.endpoint),
        api_key,
    })
}

/// The endpoint as stored: trimmed, `https://` when it names no scheme,
/// without trailing slashes, and without a pasted `/chat/completions` (or
/// `/completions`), since features add the route themselves.
pub fn normalize_endpoint(endpoint: &str) -> String {
    let url = endpoint.trim();
    if url.is_empty() {
        return String::new();
    }
    let url = if url.contains("://") {
        url.to_owned()
    } else {
        format!("https://{url}")
    };
    let mut url = url.trim_end_matches('/');
    for route in ["/chat/completions", "/completions"] {
        if let Some(base) = url.strip_suffix(route) {
            url = base.trim_end_matches('/');
            break;
        }
    }
    url.to_owned()
}

/// The scheme, host and port of an endpoint, lower case: what a key is
/// saved for.
pub fn origin(endpoint: &str) -> String {
    let url = endpoint.trim();
    let (scheme, rest) = url.split_once("://").unwrap_or(("", url));
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    format!(
        "{}://{}",
        scheme.to_ascii_lowercase(),
        host.to_ascii_lowercase()
    )
}

/// The host of `host[:port]`, without the brackets of an IPv6 literal.
fn bare_host(host: &str) -> &str {
    // A bracketed IPv6 literal carries its port after the bracket.
    match host.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or(rest),
        None => host.split(':').next().unwrap_or(host),
    }
}

fn is_loopback(host: &str) -> bool {
    let host = bare_host(host);
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// A host on the local network: a private or link-local address, a name
/// under `.local`, `.lan` or `.home.arpa`, or a name without a dot.
fn is_local_network(host: &str) -> bool {
    let host = bare_host(host).to_ascii_lowercase();
    match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(ip)) => ip.is_private() || ip.is_link_local(),
        // Unique local (fc00::/7) and link-local (fe80::/10).
        Ok(std::net::IpAddr::V6(ip)) => {
            let first = ip.segments()[0];
            first & 0xfe00 == 0xfc00 || first & 0xffc0 == 0xfe80
        }
        Err(_) => {
            !host.contains('.')
                || [".local", ".lan", ".home.arpa"]
                    .iter()
                    .any(|suffix| host.ends_with(suffix))
        }
    }
}

pub const NAME_EMPTY: &str = "Enter a name.";
pub const NAME_TAKEN: &str = "Another provider already has this name.";
pub const ENDPOINT_EMPTY: &str = "Enter the endpoint's address.";
pub const ENDPOINT_SCHEME: &str = "Enter an address such as https://api.example.com/v1";
pub const ENDPOINT_PARTS: &str =
    "Remove the user name, password, query (?…) or fragment (#…) from the endpoint.";
pub const ENDPOINT_HTTP: &str = "Use https://. Plain http:// works only for a server on this computer, or for a local server on your network without an API key.";
pub const KEY_REQUIRED: &str = "Enter the API key.";
pub const KEY_AGAIN: &str =
    "The saved key belongs to the previous endpoint. Enter the API key for this one.";

/// Accepts HTTPS, or HTTP to this computer, and with `local_network` to a
/// host on the local network too (a local server sent no key).
/// Credentials, a query or a fragment are refused, so a key cannot ride in
/// the URL. The endpoint is read as [`normalize_endpoint`] stores it. The
/// error is one of the `ENDPOINT_*` messages.
pub fn validate_endpoint(endpoint: &str, local_network: bool) -> Result<(), &'static str> {
    let url = normalize_endpoint(endpoint);
    if url.is_empty() {
        return Err(ENDPOINT_EMPTY);
    }
    let Some((scheme, rest)) = url.split_once("://") else {
        return Err(ENDPOINT_SCHEME);
    };
    let host = rest.split('/').next().unwrap_or(rest);
    if host.is_empty() || host.contains(char::is_whitespace) {
        return Err(ENDPOINT_SCHEME);
    }
    if rest.contains(['@', '?', '#']) {
        return Err(ENDPOINT_PARTS);
    }
    match scheme.to_ascii_lowercase().as_str() {
        "https" => Ok(()),
        "http" if is_loopback(host) || (local_network && is_local_network(host)) => Ok(()),
        "http" => Err(ENDPOINT_HTTP),
        _ => Err(ENDPOINT_SCHEME),
    }
}

/// What the add or edit form holds before it is saved.
#[derive(Clone, Default)]
pub struct Draft {
    pub name: String,
    pub kind: Kind,
    pub endpoint: String,
    /// Empty keeps the saved key, where one may be kept.
    pub key: Zeroizing<String>,
}

impl std::fmt::Debug for Draft {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Draft")
            .field("name", &self.name)
            .field("kind", &self.kind)
            .field("endpoint", &self.endpoint)
            .field("key", &(!self.key.is_empty()).then_some("<hidden>"))
            .finish()
    }
}

impl Draft {
    /// A form for a new provider of the default kind, named after it by
    /// `label`.
    pub fn new(label: impl Fn(Kind) -> String) -> Self {
        Self {
            name: label(Kind::default()),
            endpoint: Kind::default().default_endpoint().to_owned(),
            ..Self::default()
        }
    }

    /// A form for editing `provider`; the key stays empty, since a saved
    /// key is never shown back.
    pub fn editing(provider: &Provider) -> Self {
        Self {
            name: provider.name.clone(),
            kind: provider.kind,
            endpoint: provider.endpoint.clone(),
            key: Zeroizing::default(),
        }
    }

    /// Picks another kind, with its usual endpoint when the endpoint was
    /// empty or still the previous kind's, and its name (by `label`) when
    /// the name was empty or still the previous kind's.
    pub fn set_kind(&mut self, kind: Kind, label: impl Fn(Kind) -> String) {
        let endpoint = normalize_endpoint(&self.endpoint);
        if endpoint.is_empty() || endpoint == self.kind.default_endpoint() {
            self.endpoint = kind.default_endpoint().to_owned();
        }
        let name = self.name.trim();
        if name.is_empty() || name == label(self.kind) {
            self.name = label(kind);
        }
        self.kind = kind;
    }
}

/// What is wrong with a [`Draft`], field by field, as `&'static str`
/// messages in English for [`i18n::gettext`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Problems {
    pub name: Option<&'static str>,
    pub endpoint: Option<&'static str>,
    pub key: Option<&'static str>,
}

impl Problems {
    pub fn is_empty(&self) -> bool {
        self.name.is_none() && self.endpoint.is_none() && self.key.is_none()
    }
}

/// What the form knows of the key saved for the provider being edited.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SavedKey {
    /// A new provider: nothing is saved.
    None,
    /// Saved for this origin.
    For(bool),
    /// Not known (the keyring is still being read, or could not be).
    Unknown,
}

/// Checks a draft. `editing` is the provider being edited, `None` for a new
/// one; `others` every provider (the one edited is skipped by id); `saved`
/// whether the edited provider has a key saved for its current origin.
pub fn validate(
    draft: &Draft,
    editing: Option<&Provider>,
    others: &[Provider],
    saved: SavedKey,
) -> Problems {
    let mut problems = Problems::default();
    let name = draft.name.trim();
    if name.is_empty() {
        problems.name = Some(NAME_EMPTY);
    } else if others.iter().any(|other| {
        editing.is_none_or(|editing| editing.id != other.id)
            && crate::util::search_key(other.name.trim()) == crate::util::search_key(name)
    }) {
        problems.name = Some(NAME_TAKEN);
    }
    // A local server may be reached over the network in plain HTTP while
    // no key goes with the request.
    let kept = editing
        .is_some_and(|old| origin(&old.endpoint) == origin(&normalize_endpoint(&draft.endpoint)))
        && saved == SavedKey::For(true);
    let keyless = draft.kind == Kind::Local && draft.key.trim().is_empty() && !kept;
    problems.endpoint = validate_endpoint(&draft.endpoint, keyless).err();
    if draft.key.trim().is_empty() && draft.kind.needs_key() {
        problems.key = match editing {
            None => Some(KEY_REQUIRED),
            Some(old) if moved(old, draft) => Some(KEY_AGAIN),
            Some(_) => match saved {
                SavedKey::For(true) | SavedKey::Unknown => None,
                SavedKey::For(false) | SavedKey::None => Some(KEY_REQUIRED),
            },
        };
    }
    problems
}

/// Whether the draft moves `old` to another origin, which its key does not
/// follow.
pub fn moved(old: &Provider, draft: &Draft) -> bool {
    old.origin() != origin(&normalize_endpoint(&draft.endpoint))
}

/// What saving a draft does to the keyring, decided before anything moves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyChange {
    /// The saved key stays.
    Keep,
    /// The typed key is saved for the endpoint's origin.
    Save,
    /// The saved key goes: the endpoint moved and no key is needed there.
    Remove,
}

/// The provider a valid draft becomes, and what happens to its key.
pub fn apply(draft: &Draft, editing: Option<&Provider>) -> (Provider, KeyChange) {
    let provider = Provider {
        id: editing.map_or_else(ProviderId::new, |old| old.id.clone()),
        name: draft.name.trim().to_owned(),
        kind: draft.kind,
        endpoint: normalize_endpoint(&draft.endpoint),
    };
    let moved = editing.is_some_and(|old| old.origin() != provider.origin());
    let change = if !draft.key.trim().is_empty() {
        KeyChange::Save
    } else if moved {
        KeyChange::Remove
    } else {
        KeyChange::Keep
    };
    (provider, change)
}

/// Puts `provider` in the list: in place of the one with its id, else last.
pub fn upsert(list: &mut Vec<Provider>, provider: Provider) {
    match list.iter_mut().find(|old| old.id == provider.id) {
        Some(old) => *old = provider,
        None => list.push(provider),
    }
}

/// Parlo (fork): the demo's providers (`--demo-page llm-providers…`), with
/// keys in a store of the demo's own. Synthetic names and keys only.
#[cfg(any(test, feature = "demo"))]
pub fn demo_providers() -> Vec<Provider> {
    let provider = |id: &str, name: &str, kind: Kind, endpoint: &str| Provider {
        id: ProviderId(id.to_owned()),
        name: name.to_owned(),
        kind,
        endpoint: endpoint.to_owned(),
    };
    vec![
        provider(
            "demo-openrouter",
            "OpenRouter (work)",
            Kind::OpenRouter,
            Kind::OpenRouter.default_endpoint(),
        ),
        provider(
            "demo-ollama",
            "Ollama on this PC",
            Kind::Local,
            Kind::Local.default_endpoint(),
        ),
        provider(
            "demo-gemini",
            "Gemini",
            Kind::Gemini,
            "https://gateway.example.com/gemini/v1",
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn provider(name: &str, kind: Kind, endpoint: &str) -> Provider {
        Provider {
            id: ProviderId::new(),
            name: name.into(),
            kind,
            endpoint: endpoint.into(),
        }
    }

    fn draft(name: &str, kind: Kind, endpoint: &str, key: &str) -> Draft {
        Draft {
            name: name.into(),
            kind,
            endpoint: endpoint.into(),
            key: Zeroizing::new(key.into()),
        }
    }

    #[test]
    fn ids_are_random_and_survive_the_settings_file() {
        let a = ProviderId::new();
        let b = ProviderId::new();
        assert_ne!(a, b);
        assert_eq!(a.as_str().len(), 16);
        let saved = provider("Work", Kind::OpenAi, "https://api.openai.com/v1");
        let json = serde_json::to_string(&saved).unwrap();
        assert!(json.contains("\"kind\":\"open-ai\""), "{json}");
        assert_eq!(serde_json::from_str::<Provider>(&json).unwrap(), saved);
    }

    #[test]
    fn settings_without_providers_still_load() {
        let settings: Settings = serde_json::from_str("{}").unwrap();
        assert!(list(&settings).is_empty());
        let mut settings = Settings::default();
        let work = provider("Work", Kind::OpenRouter, "https://openrouter.ai/api/v1");
        settings.llm_providers.push(work.clone());
        let json = serde_json::to_string(&settings).unwrap();
        let back: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(find(&back, &work.id), Some(&work));
        assert_eq!(find(&back, &ProviderId::new()), None);
    }

    #[test]
    fn only_https_or_this_computer_is_accepted() {
        let check = |url| validate_endpoint(url, false);
        assert_eq!(check("https://api.openai.com/v1"), Ok(()));
        assert_eq!(check("http://localhost:11434/v1"), Ok(()));
        assert_eq!(check("http://127.0.0.1:8080"), Ok(()));
        assert_eq!(check("http://[::1]:8080/v1"), Ok(()));
        assert_eq!(check("api.openai.com/v1"), Ok(()), "https:// is assumed");
        assert_eq!(check(""), Err(ENDPOINT_EMPTY));
        assert_eq!(check("   "), Err(ENDPOINT_EMPTY));
        assert_eq!(check("ftp://example.com"), Err(ENDPOINT_SCHEME));
        assert_eq!(check("https://"), Err(ENDPOINT_SCHEME));
        assert_eq!(check("https://exa mple.com"), Err(ENDPOINT_SCHEME));
        assert_eq!(check("http://example.com/v1"), Err(ENDPOINT_HTTP));
        assert_eq!(check("http://localhost.example.com/v1"), Err(ENDPOINT_HTTP));
        assert_eq!(check("http://192.168.1.20:11434/v1"), Err(ENDPOINT_HTTP));
        for url in [
            "https://user:pass@example.com/v1",
            "https://example.com/v1?key=1",
            "https://example.com/v1#key",
        ] {
            assert_eq!(check(url), Err(ENDPOINT_PARTS), "{url}");
        }
    }

    #[test]
    fn plain_http_reaches_the_local_network_only_without_a_key() {
        let check = |url| validate_endpoint(url, true);
        for url in [
            "http://192.168.1.20:11434/v1",
            "http://10.0.0.5/v1",
            "http://169.254.3.4/v1",
            "http://[fd12::1]:8080/v1",
            "http://[fe80::1]/v1",
            "http://nas:11434/v1",
            "http://gpu-box.local:1234/v1",
            "http://llm.home.arpa/v1",
        ] {
            assert_eq!(check(url), Ok(()), "{url}");
        }
        for url in [
            "http://8.8.8.8/v1",
            "http://llm.example.com/v1",
            "http://[2001:db8::1]/v1",
        ] {
            assert_eq!(check(url), Err(ENDPOINT_HTTP), "{url}");
        }

        let others = Vec::new();
        let lan = |key: &str| draft("Box", Kind::Local, "http://192.168.1.20:11434/v1", key);
        assert!(validate(&lan(""), None, &others, SavedKey::None).is_empty());
        assert_eq!(
            validate(&lan("sk"), None, &others, SavedKey::None).endpoint,
            Some(ENDPOINT_HTTP),
            "a key never crosses the network in plain HTTP"
        );
        let saved = provider("Box", Kind::Local, "http://192.168.1.20:11434/v1");
        assert_eq!(
            validate(&lan(""), Some(&saved), &others, SavedKey::For(true)).endpoint,
            Some(ENDPOINT_HTTP),
            "nor does a key kept from before"
        );
        let openai = draft("Box", Kind::OpenAi, "http://192.168.1.20/v1", "");
        assert_eq!(
            validate(&openai, None, &others, SavedKey::None).endpoint,
            Some(ENDPOINT_HTTP)
        );
    }

    #[test]
    fn a_pasted_route_or_missing_scheme_is_tidied() {
        assert_eq!(
            normalize_endpoint(" https://api.openai.com/v1/chat/completions/ "),
            "https://api.openai.com/v1"
        );
        assert_eq!(
            normalize_endpoint("http://localhost:1234/v1/completions"),
            "http://localhost:1234/v1"
        );
        assert_eq!(normalize_endpoint("api.x.ai/v1"), "https://api.x.ai/v1");
        assert_eq!(normalize_endpoint("  "), "");
    }

    #[test]
    fn a_key_belongs_to_its_endpoints_origin() {
        assert_eq!(
            origin("HTTPS://API.OpenAI.com/v1/"),
            "https://api.openai.com"
        );
        assert_eq!(
            origin("http://localhost:11434/v1"),
            "http://localhost:11434"
        );
        assert_ne!(
            origin("http://localhost:11434/v1"),
            origin("http://localhost:1234/v1")
        );
        assert_eq!(
            origin("https://openrouter.ai/api/v1"),
            origin("https://openrouter.ai/other")
        );
    }

    #[test]
    fn a_new_provider_needs_a_unique_name_an_endpoint_and_a_key() {
        let others = vec![provider("Work", Kind::OpenAi, "https://api.openai.com/v1")];
        let problems = validate(
            &draft("", Kind::OpenAi, "", ""),
            None,
            &others,
            SavedKey::None,
        );
        assert_eq!(problems.name, Some(NAME_EMPTY));
        assert_eq!(problems.endpoint, Some(ENDPOINT_EMPTY));
        assert_eq!(problems.key, Some(KEY_REQUIRED));
        let taken = draft(" wörk ", Kind::OpenAi, "https://x.example/v1", "k");
        assert_eq!(
            validate(&taken, None, &others, SavedKey::None).name,
            Some(NAME_TAKEN),
            "names compare without case or accents"
        );
        let fine = draft("Home", Kind::OpenAi, "https://x.example/v1", "sk-1");
        assert!(validate(&fine, None, &others, SavedKey::None).is_empty());
        let local = draft("Ollama", Kind::Local, "http://localhost:11434/v1", "");
        assert!(
            validate(&local, None, &others, SavedKey::None).is_empty(),
            "a local server may have no key"
        );
    }

    #[test]
    fn editing_keeps_the_key_until_the_endpoint_moves() {
        let work = provider("Work", Kind::OpenAi, "https://api.openai.com/v1");
        let others = vec![work.clone()];
        let renamed = draft("Work 2", Kind::OpenAi, "https://api.openai.com/v1/", "");
        assert!(
            validate(&renamed, Some(&work), &others, SavedKey::For(true)).is_empty(),
            "its own name is not taken, and the key stays"
        );
        let (saved, change) = apply(&renamed, Some(&work));
        assert_eq!(saved.id, work.id);
        assert_eq!(saved.endpoint, "https://api.openai.com/v1");
        assert_eq!(change, KeyChange::Keep);

        let moved = draft("Work", Kind::OpenAi, "https://proxy.example.com/v1", "");
        assert_eq!(
            validate(&moved, Some(&work), &others, SavedKey::For(true)).key,
            Some(KEY_AGAIN)
        );
        let moved = draft("Work", Kind::OpenAi, "https://proxy.example.com/v1", "sk-2");
        assert!(validate(&moved, Some(&work), &others, SavedKey::For(true)).is_empty());
        assert_eq!(apply(&moved, Some(&work)).1, KeyChange::Save);

        let missing = draft("Work", Kind::OpenAi, "https://api.openai.com/v1", "");
        assert_eq!(
            validate(&missing, Some(&work), &others, SavedKey::For(false)).key,
            Some(KEY_REQUIRED)
        );
        assert_eq!(
            validate(&missing, Some(&work), &others, SavedKey::Unknown).key,
            None,
            "an unread keyring does not block a rename"
        );

        let local = provider("Box", Kind::Local, "http://localhost:11434/v1");
        let moved = draft("Box", Kind::Local, "http://localhost:1234/v1", "");
        assert!(
            validate(
                &moved,
                Some(&local),
                std::slice::from_ref(&local),
                SavedKey::For(true)
            )
            .is_empty()
        );
        assert_eq!(
            apply(&moved, Some(&local)).1,
            KeyChange::Remove,
            "a key saved for the old address does not follow it"
        );
    }

    #[test]
    fn choosing_a_kind_offers_its_endpoint_but_keeps_one_typed() {
        let label = |kind: Kind| kind.label().to_owned();
        let mut form = Draft::new(label);
        assert_eq!(form.endpoint, Kind::OpenAi.default_endpoint());
        assert_eq!(form.name, "OpenAI");
        form.set_kind(Kind::Gemini, label);
        assert_eq!(form.endpoint, Kind::Gemini.default_endpoint());
        assert_eq!(form.name, "Gemini");
        form.endpoint = "https://gateway.example.com/v1".into();
        form.name = "Gateway".into();
        form.set_kind(Kind::Grok, label);
        assert_eq!(form.endpoint, "https://gateway.example.com/v1");
        assert_eq!(form.name, "Gateway", "a name typed stays");
        assert_eq!(form.kind, Kind::Grok);
    }

    #[test]
    fn upsert_replaces_in_place_or_appends() {
        let mut list = vec![
            provider("A", Kind::OpenAi, "https://a.example"),
            provider("B", Kind::OpenAi, "https://b.example"),
        ];
        let mut b = list[1].clone();
        b.name = "B2".into();
        upsert(&mut list, b);
        assert_eq!(list[1].name, "B2");
        upsert(&mut list, provider("C", Kind::Local, "http://localhost"));
        assert_eq!(list.len(), 3);
    }

    #[test]
    fn keys_never_show_in_debug() {
        let form = draft("Work", Kind::OpenAi, "https://x.example", "sk-secret");
        assert!(!format!("{form:?}").contains("sk-secret"));
        let resolved = Resolved {
            id: ProviderId::new(),
            name: "Work".into(),
            kind: Kind::OpenAi,
            endpoint: "https://x.example".into(),
            api_key: Some(Zeroizing::new("sk-secret".into())),
        };
        assert!(!format!("{resolved:?}").contains("sk-secret"));
    }

    #[test]
    fn resolve_hands_out_a_key_only_for_its_origin() {
        let mut settings = Settings::default();
        let work = provider("Work", Kind::OpenAi, "https://api.openai.com/v1/");
        settings.llm_providers.push(work.clone());
        assert_eq!(
            resolve(&settings, &work.id).unwrap_err(),
            ResolveError::NoKey
        );
        keys::save(&work.id, &work.origin(), "sk-test").unwrap();
        let resolved = resolve(&settings, &work.id).unwrap();
        assert_eq!(resolved.endpoint, "https://api.openai.com/v1");
        assert_eq!(
            resolved.api_key.as_deref().map(String::as_str),
            Some("sk-test")
        );

        settings.llm_providers[0].endpoint = "https://proxy.example.com/v1".into();
        assert_eq!(
            resolve(&settings, &work.id).unwrap_err(),
            ResolveError::KeyForOtherEndpoint
        );
        assert_eq!(
            resolve(&settings, &ProviderId::new()).unwrap_err(),
            ResolveError::Unknown
        );

        let local = provider("Box", Kind::Local, "http://localhost:11434/v1");
        settings.llm_providers.push(local.clone());
        let resolved = resolve(&settings, &local.id).unwrap();
        assert!(resolved.api_key.is_none());
        keys::delete(&work.id).unwrap();
    }
}
