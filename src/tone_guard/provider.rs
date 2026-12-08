//! The endpoints and their API keys in the OS keyring.
//!
//! The compiling and rewriting models speak OpenAI's
//! `POST /chat/completions`, so OpenRouter, OpenAI and a local server work
//! alike. The classifier speaks OpenRouter's Decisions API, on the same
//! host ([`decisions_url`]), so its key never goes anywhere else. Every
//! request, whatever it is for (compile, classify, rewrite), goes through one
//! shared client (`client`): the Settings proxy, except to this computer,
//! which it reaches directly, so a key never crosses a proxy in plain HTTP;
//! and the system's trust store (rustls-platform-verifier, as reqwest's other
//! clients here), with Mozilla's roots added, so a CA the system trusts (a
//! company's, an antivirus's HTTPS inspection) is trusted here too. A key
//! travels only
//! in the `Authorization` header: it is never in a URL, an error or a log
//! line, and a provider's error body is never echoed either. The keyring is
//! only read off the window's thread: the worker's blocking tasks keep what
//! it holds in [`key_state`].
//!
//! Each key is stored with the origin (scheme, host and port) it was saved
//! for, and is only sent there: an endpoint changed after a key was saved
//! asks for the key again instead of receiving it.

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use keyring_core::api::CredentialStoreApi;
use zeroize::Zeroizing;

use super::{Decide, KeyKind, Model, Purpose, Reply, Target};

/// Keyring service shared with the archive key, under identities of their
/// own, so no entry can read or replace another.
const SERVICE: &str = "rocks.zapfast.ZapFast";

fn identity(kind: KeyKind) -> &'static str {
    match kind {
        KeyKind::Classifier => "tone-guard-api-key",
        KeyKind::Rewrite => "tone-guard-rewrite-api-key",
    }
}

/// Room for a rewritten message.
const REWRITE_TOKENS: u32 = 2048;
/// Room for the compiled questions.
const COMPILE_TOKENS: u32 = 2500;

/// Where the Decisions API is answered, on an endpoint's host.
const DECISIONS_PATH: &str = "/api/alpha/decisions";

/// The Decisions API on the host of `base_url`: OpenRouter's
/// `https://openrouter.ai/api/alpha/decisions` for its
/// `https://openrouter.ai/api/v1`. The same origin as the endpoint, so the
/// key saved for it ([`origin`]) is the one sent.
pub fn decisions_url(base_url: &str) -> String {
    format!("{}{DECISIONS_PATH}", origin(base_url))
}

/// How long the classifier may take: every guarded send waits for it.
const DECIDE_TIMEOUT: Duration = Duration::from_secs(20);

fn timeout(purpose: Purpose) -> Duration {
    Duration::from_secs(match purpose {
        Purpose::Rewrite => 45,
        Purpose::Compile => 60,
    })
}

/// An endpoint with its key: chat models ([`Model`]) and the Decisions API
/// ([`Decide`]) on the same host.
pub struct Endpoint {
    url: String,
    /// The Decisions API on the same host.
    decisions: String,
    key: Zeroizing<String>,
    /// On this computer: reached without the proxy.
    local: bool,
    /// The host and port, named when it cannot be reached.
    host: String,
}

impl Endpoint {
    /// Checks the URL and joins the endpoint's path to it.
    pub fn new(base_url: &str, key: Zeroizing<String>) -> Result<Self, String> {
        validate_base_url(base_url)?;
        let base = base_url.trim().trim_end_matches('/');
        let host = origin(base)
            .split_once("://")
            .map(|(_, host)| host.to_owned())
            .unwrap_or_default();
        Ok(Self {
            host,
            url: format!("{base}/chat/completions"),
            decisions: decisions_url(base),
            key,
            local: base
                .split_once("://")
                .is_some_and(|(_, rest)| is_loopback(rest.split('/').next().unwrap_or(rest))),
        })
    }

    /// The endpoint of `target` with its stored key, when the key was saved
    /// for this endpoint's origin. Blocks on the keyring.
    pub fn of(target: &Target) -> Result<Self, String> {
        let key = match api_key(target.key) {
            Ok(Some((saved_for, key))) => {
                if saved_for != origin(&target.base_url) {
                    return Err(super::KEY_ELSEWHERE.to_owned());
                }
                key
            }
            Ok(None) => {
                return Err(match target.key {
                    KeyKind::Classifier => super::NO_KEY,
                    KeyKind::Rewrite => super::NO_REWRITE_KEY,
                }
                .to_owned());
            }
            Err(error) => return Err(format!("{error:#}")),
        };
        Self::new(&target.base_url, key)
    }

    /// The request's JSON body.
    fn body(&self, model: &str, system: &str, user: &str, purpose: Purpose) -> String {
        let max_tokens = match purpose {
            Purpose::Rewrite => REWRITE_TOKENS,
            Purpose::Compile => COMPILE_TOKENS,
        };
        serde_json::json!({
            "model": model,
            "messages": [
                {"role": "system", "content": system},
                {"role": "user", "content": user},
            ],
            "max_tokens": max_tokens,
            "temperature": 0,
        })
        .to_string()
    }

    /// Posts `body` to `url` and hands back the answer's body. A provider's
    /// error body is never read, so never echoed.
    fn post(
        &self,
        url: &str,
        body: &str,
        model: &str,
        timeout: Duration,
    ) -> Result<String, String> {
        let unreachable = |error: &dyn std::fmt::Display| {
            format!(
                "The provider at {} could not be reached: {error}",
                self.host
            )
        };
        let response = client(self.local)
            .map_err(|error| unreachable(&error))?
            .post(url)
            .bearer_auth(self.key.as_str())
            .header("Content-Type", "application/json")
            .timeout(timeout)
            .body(body.to_owned())
            .send()
            .map_err(|error| unreachable(&Chain(&error.without_url())))?;
        match response.status().as_u16() {
            200..=299 => response
                .text()
                .map_err(|_| "The provider's answer could not be read".to_owned()),
            code @ (401 | 403) => Err(format!("The provider refused the API key (HTTP {code})")),
            code => Err(format!("The provider answered HTTP {code} for {model}")),
        }
    }
}

impl Model for Endpoint {
    fn ask(
        &self,
        model: &str,
        system: &str,
        user: &str,
        purpose: Purpose,
    ) -> Result<Reply, String> {
        let body = self.body(model, system, user, purpose);
        parse_reply(&self.post(&self.url, &body, model, timeout(purpose))?)
    }
}

impl Decide for Endpoint {
    fn decide(&self, model: &str, body: &serde_json::Value) -> Result<String, String> {
        self.post(&self.decisions, &body.to_string(), model, DECIDE_TIMEOUT)
    }
}

/// The clients every request shares, one through the proxy and one for this
/// computer, made again only when the Settings proxy changes.
struct Clients {
    proxy: Option<crate::proxy::Proxy>,
    remote: Option<reqwest::blocking::Client>,
    local: Option<reqwest::blocking::Client>,
}

static CLIENTS: Mutex<Clients> = Mutex::new(Clients {
    proxy: None,
    remote: None,
    local: None,
});

/// The shared client for an endpoint on this computer (`local`, without the
/// proxy) or elsewhere (through the Settings proxy, else the environment's,
/// which reqwest reads itself). Both verify with the system's trust store
/// plus Mozilla's roots ([`trust_fallback`]): ureq's agent, which trusted
/// Mozilla's roots alone, failed with `UnknownIssuer` behind a CA only the
/// system trusts (#106). Timeouts are set per request.
fn client(local: bool) -> Result<reqwest::blocking::Client, String> {
    let proxy = crate::proxy::from_settings();
    let mut clients = CLIENTS.lock().unwrap_or_else(PoisonError::into_inner);
    if clients.proxy != proxy {
        clients.remote = None;
        clients.proxy = proxy;
    }
    let slot = if local {
        &mut clients.local
    } else {
        &mut clients.remote
    };
    if let Some(client) = slot {
        return Ok(client.clone());
    }
    crate::proxy::https_ready();
    let mut builder = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .tls_certs_merge(trust_fallback());
    builder = if local {
        builder.no_proxy()
    } else if let Some(proxy) = crate::proxy::reqwest_proxy() {
        builder.proxy(proxy)
    } else {
        builder
    };
    let client = builder
        .build()
        .map_err(|error| format!("{}", Chain(&error)))?;
    *slot = Some(client.clone());
    Ok(client)
}

/// Mozilla's root certificates, added to the system's: they keep a system
/// with no readable store (a minimal Linux) working, and trust nothing the
/// old client did not.
fn trust_fallback() -> Vec<reqwest::Certificate> {
    webpki_root_certs::TLS_SERVER_ROOT_CERTS
        .iter()
        .filter_map(|der| reqwest::Certificate::from_der(der).ok())
        .collect()
}

/// An error with its causes, "error: cause: cause", since reqwest's own text
/// stops at "error sending request" and the cause ("invalid peer
/// certificate: UnknownIssuer") is what tells a reader what went wrong.
struct Chain<'a>(&'a (dyn std::error::Error + 'static));

impl std::fmt::Display for Chain<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut last = self.0.to_string();
        write!(f, "{last}")?;
        let mut cause = self.0.source();
        while let Some(error) = cause {
            let text = error.to_string();
            // hyper and rustls sometimes repeat their cause in their own text.
            if !text.is_empty() && !last.contains(&text) {
                write!(f, ": {text}")?;
            }
            last = text;
            cause = error.source();
        }
        Ok(())
    }
}

/// Reads an OpenAI-style chat completion: the first choice's text.
pub fn parse_reply(body: &str) -> Result<Reply, String> {
    let json: serde_json::Value = serde_json::from_str(body)
        .map_err(|_| "The provider's answer was not understood".to_owned())?;
    let text = json["choices"][0]["message"]["content"]
        .as_str()
        .ok_or_else(|| "The provider's answer had no text".to_owned())?;
    Ok(Reply {
        text: text.to_owned(),
    })
}

/// Accepts HTTPS, or HTTP to this computer only. Credentials, a query or a
/// fragment in the URL are refused, so a key cannot ride in it.
pub fn validate_base_url(url: &str) -> Result<(), String> {
    let url = url.trim();
    let Some((scheme, rest)) = url.split_once("://") else {
        return Err("The tone guard endpoint must start with https://".to_owned());
    };
    if rest.is_empty() || rest.contains(['@', '?', '#']) {
        return Err(
            "The tone guard endpoint must not hold credentials, a query or a fragment".to_owned(),
        );
    }
    let host = rest.split('/').next().unwrap_or(rest);
    match scheme.to_ascii_lowercase().as_str() {
        "https" => Ok(()),
        "http" if is_loopback(host) => Ok(()),
        "http" => Err("HTTP is allowed only for an endpoint on this computer".to_owned()),
        _ => Err("The tone guard endpoint must start with https://".to_owned()),
    }
}

/// The scheme, host and port of an endpoint, lower case: what a key is
/// saved for.
pub fn origin(base_url: &str) -> String {
    let url = base_url.trim();
    let (scheme, rest) = url.split_once("://").unwrap_or(("", url));
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    format!(
        "{}://{}",
        scheme.to_ascii_lowercase(),
        host.to_ascii_lowercase()
    )
}

fn is_loopback(host: &str) -> bool {
    // A bracketed IPv6 literal carries its port after the bracket.
    let host = match host.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or(rest),
        None => host.split(':').next().unwrap_or(host),
    };
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// What is known of a stored key, without the key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyState {
    /// Not read yet.
    Unknown,
    /// Being read.
    Checking,
    Absent,
    Present,
    /// The keyring could not be read (locked, or unavailable).
    Unreadable,
}

/// [`KeyState`] of each key as last read or written off the window's thread.
static CLASSIFIER_KEY: AtomicU8 = AtomicU8::new(0);
static REWRITE_KEY: AtomicU8 = AtomicU8::new(0);

fn slot(kind: KeyKind) -> &'static AtomicU8 {
    match kind {
        KeyKind::Classifier => &CLASSIFIER_KEY,
        KeyKind::Rewrite => &REWRITE_KEY,
    }
}

/// What is known of a stored key. Never touches the keyring.
pub fn key_state(kind: KeyKind) -> KeyState {
    match slot(kind).load(Ordering::Relaxed) {
        1 => KeyState::Absent,
        2 => KeyState::Present,
        3 => KeyState::Checking,
        4 => KeyState::Unreadable,
        _ => KeyState::Unknown,
    }
}

/// Forgets an unreadable keyring, so that it is read again.
pub fn forget_key_state(kind: KeyKind) {
    let _ = slot(kind).compare_exchange(4, 0, Ordering::Relaxed, Ordering::Relaxed);
}

/// Claims a read of the keyring while nothing is known: true for the caller
/// that should make it.
pub fn claim_key_check(kind: KeyKind) -> bool {
    slot(kind)
        .compare_exchange(0, 3, Ordering::Relaxed, Ordering::Relaxed)
        .is_ok()
}

/// Reads whether a key is stored, for [`key_state`]. Blocks on the keyring:
/// never call it on the window's thread.
pub fn check_key(kind: KeyKind) {
    let state = match api_key(kind) {
        Ok(Some(_)) => 2,
        Ok(None) => 1,
        Err(_) => 4,
    };
    slot(kind).store(state, Ordering::Relaxed);
}

/// Stores a key for the endpoint `origin` ([`origin`]) and reads it back; an
/// empty one removes the entry. Blocks on the keyring: never call it on the
/// window's thread.
pub fn set_api_key(kind: KeyKind, origin: &str, key: &str) -> Result<()> {
    let entry = entry(kind)?;
    let key = key.trim();
    if key.is_empty() {
        match entry.delete_credential() {
            Ok(()) | Err(keyring_core::Error::NoEntry) => {}
            Err(error) => return Err(error).context("Could not remove the tone guard API key"),
        }
        slot(kind).store(1, Ordering::Relaxed);
        return Ok(());
    }
    let secret = Zeroizing::new(format!("{origin}\n{key}"));
    entry
        .set_secret(secret.as_bytes())
        .context("Could not save the tone guard API key in the OS keyring")?;
    let saved = Zeroizing::new(
        entry
            .get_secret()
            .context("Could not verify the saved tone guard API key")?,
    );
    ensure!(
        saved.as_slice() == secret.as_bytes(),
        "The OS keyring did not keep the tone guard API key"
    );
    slot(kind).store(2, Ordering::Relaxed);
    Ok(())
}

/// A stored key with the origin it was saved for, `None` when there is
/// none. Blocks on the keyring.
pub fn api_key(kind: KeyKind) -> Result<Option<(String, Zeroizing<String>)>> {
    match entry(kind)?.get_secret() {
        Ok(secret) => {
            let secret = Zeroizing::new(secret);
            let text = std::str::from_utf8(&secret)
                .context("The tone guard API key in the OS keyring is not text")?;
            let (origin, key) = text.split_once('\n').unwrap_or(("", text));
            Ok(Some((origin.to_owned(), Zeroizing::new(key.to_owned()))))
        }
        Err(keyring_core::Error::NoEntry) => Ok(None),
        Err(error) => Err(error).context("Unlock your OS keyring and try again"),
    }
}

fn entry(kind: KeyKind) -> Result<keyring_core::Entry> {
    #[cfg(target_os = "linux")]
    let store = zbus_secret_service_keyring_store::Store::new();
    #[cfg(target_os = "macos")]
    let store = apple_native_keyring_store::keychain::Store::new();
    #[cfg(windows)]
    let store = windows_native_keyring_store::Store::new();
    let store = store.context("Unlock your OS keyring and try again")?;
    store
        .build(SERVICE, identity(kind), None)
        .context("The OS keyring could not open the tone guard API key")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unreachable_provider_is_named_with_its_cause_and_never_the_key() {
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let endpoint = Endpoint::new(
            &format!("http://127.0.0.1:{port}/v1"),
            Zeroizing::new("secret-key".into()),
        )
        .unwrap();
        assert_eq!(endpoint.host, format!("127.0.0.1:{port}"));
        let asked = [Purpose::Compile, Purpose::Rewrite]
            .map(|purpose| endpoint.ask("m", "s", "u", purpose).unwrap_err());
        let decided = endpoint.decide("m", &serde_json::json!({})).unwrap_err();
        for error in asked.into_iter().chain([decided]) {
            let prefix = format!("The provider at 127.0.0.1:{port} could not be reached: ");
            assert!(error.starts_with(&prefix), "{error}");
            // The cause, not only reqwest's "error sending request".
            assert!(error[prefix.len()..].contains(": "), "{error}");
            assert!(
                !error.contains("secret-key") && !error.contains("/v1"),
                "{error}"
            );
        }
    }

    #[test]
    fn every_request_shares_a_client_that_also_trusts_mozillas_roots() {
        assert!(trust_fallback().len() > 100);
        client(true).unwrap();
        client(false).unwrap();
        let clients = CLIENTS.lock().unwrap_or_else(PoisonError::into_inner);
        assert!(clients.local.is_some() && clients.remote.is_some());
    }

    #[test]
    fn an_endpoints_host_keeps_its_port_and_drops_its_path() {
        let endpoint = Endpoint::new(
            "https://OpenRouter.ai:8443/api/v1",
            Zeroizing::new("k".into()),
        )
        .unwrap();
        assert_eq!(endpoint.host, "openrouter.ai:8443");
    }

    #[test]
    fn only_https_or_this_computer_is_accepted() {
        assert!(validate_base_url("https://openrouter.ai/api/v1").is_ok());
        assert!(validate_base_url("http://localhost:11434/v1").is_ok());
        assert!(validate_base_url("http://127.0.0.1/v1").is_ok());
        assert!(validate_base_url("http://[::1]:8080/v1").is_ok());
        assert!(validate_base_url("http://example.com/v1").is_err());
        assert!(validate_base_url("https://user:pw@example.com").is_err());
        assert!(validate_base_url("https://example.com/v1?key=x").is_err());
        assert!(validate_base_url("ftp://example.com").is_err());
        assert!(validate_base_url("example.com").is_err());
        assert!(validate_base_url("http://127.evil.com/v1").is_err());
        assert!(validate_base_url("http://localhost.evil.com/v1").is_err());
        assert!(validate_base_url("http://[::2]/v1").is_err());
    }

    #[test]
    fn a_key_belongs_to_its_endpoints_origin() {
        assert_eq!(
            origin(" HTTPS://OpenRouter.ai/api/v1/ "),
            "https://openrouter.ai"
        );
        assert_eq!(
            origin("http://localhost:11434/v1"),
            "http://localhost:11434"
        );
        assert_ne!(
            origin("https://openrouter.ai/api/v1"),
            origin("https://openrouter.ai.evil.com/api/v1")
        );
        assert_ne!(
            origin("https://example.com/v1"),
            origin("http://example.com/v1")
        );
    }

    #[test]
    fn the_classifier_is_asked_at_the_decisions_api_on_the_same_host() {
        let endpoint =
            Endpoint::new("https://openrouter.ai/api/v1/", Zeroizing::new("k".into())).unwrap();
        assert_eq!(
            endpoint.url,
            "https://openrouter.ai/api/v1/chat/completions"
        );
        assert_eq!(
            endpoint.decisions,
            "https://openrouter.ai/api/alpha/decisions"
        );
        assert_eq!(
            origin(&endpoint.decisions),
            origin("https://openrouter.ai/api/v1"),
            "the key saved for the endpoint is the one it gets"
        );
        let rewrite: serde_json::Value =
            serde_json::from_str(&endpoint.body("m", "s", "u", Purpose::Rewrite)).unwrap();
        assert_eq!(rewrite["messages"][1]["content"], "u");
        assert_eq!(rewrite["model"], "m");
        let local = Endpoint::new("http://localhost:1234/v1", Zeroizing::new("k".into())).unwrap();
        assert!(local.local);
        assert_eq!(local.decisions, "http://localhost:1234/api/alpha/decisions");
    }

    #[test]
    fn replies_are_read_and_bodies_never_echoed() {
        assert_eq!(
            parse_reply(r#"{"choices":[{"message":{"content":"ok"}}]}"#).unwrap(),
            Reply { text: "ok".into() }
        );
        let error = parse_reply("<html>secret body</html>").unwrap_err();
        assert!(!error.contains("secret"));
        assert!(parse_reply(r#"{"choices":[]}"#).is_err());
    }
}
