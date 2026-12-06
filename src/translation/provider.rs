//! The chat endpoint and the API key in the OS keyring.
//!
//! Every provider speaks OpenAI's `POST /chat/completions`, so OpenRouter,
//! OpenAI and a local server work alike. Every request goes through one
//! shared client (`client`): the Settings proxy, except to this computer,
//! which it reaches directly, so the key never crosses a proxy in plain HTTP;
//! and the system's trust store (rustls-platform-verifier, as reqwest's other
//! clients here), with Mozilla's roots added, so a CA the system trusts (a
//! company's, an antivirus's HTTPS inspection) is trusted here too. The key
//! travels only in the `Authorization` header: it is never in a URL, an error or a log line,
//! and a provider's error body is never echoed either. The keyring is only
//! read off the window's thread: the worker's blocking tasks keep what it
//! holds in [`key_state`].

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use keyring_core::api::CredentialStoreApi;
use zeroize::Zeroizing;

use super::{Config, Limit, Model, RATE_LIMITED, Reply, Usage};

/// Keyring service shared with the archive key, under an identity of its
/// own, so neither entry can read or replace the other.
const SERVICE: &str = "rocks.zapfast.ZapFast";
/// The key's keyring identity: a fixed name, never user content.
const IDENTITY: &str = "translation-api-key";
/// How long a translation may take.
const TIMEOUT: Duration = Duration::from_secs(45);
/// How long a one-word answer may take.
const WORD_TIMEOUT: Duration = Duration::from_secs(10);
/// Room for a one-word answer, with some to spare for a model that
/// reasons anyway.
const WORD_TOKENS: u32 = 32;
/// Room for the translation model's answer to the connection test, as for
/// a short message.
const TEST_TOKENS: u32 = 256;

/// The chat endpoint with its key, as [`Model`] for the pipeline.
pub struct Endpoint {
    url: String,
    key: Zeroizing<String>,
    /// OpenRouter takes a `reasoning` setting other providers may refuse.
    openrouter: bool,
    /// On this computer: reached without the proxy.
    local: bool,
    /// The host and port, lower case, named when it cannot be reached.
    host: String,
}

impl Endpoint {
    /// Checks the URL and joins the endpoint's path to it.
    pub fn new(config: &Config, key: Zeroizing<String>) -> Result<Self, String> {
        validate_base_url(&config.base_url)?;
        let base = config.base_url.trim().trim_end_matches('/');
        let host = base
            .split_once("://")
            .map(|(_, rest)| rest.split('/').next().unwrap_or(rest))
            .unwrap_or_default()
            .to_ascii_lowercase();
        Ok(Self {
            host,
            url: format!("{base}/chat/completions"),
            key,
            openrouter: base
                .to_ascii_lowercase()
                .starts_with("https://openrouter.ai/"),
            local: base
                .split_once("://")
                .is_some_and(|(_, rest)| is_loopback(rest.split('/').next().unwrap_or(rest))),
        })
    }

    /// The request's JSON body.
    fn body(&self, model: &str, system: &str, user: &str, limit: Limit) -> String {
        let max_tokens = match limit {
            Limit::Word => WORD_TOKENS,
            Limit::Text(tokens) => tokens,
        };
        let mut body = serde_json::json!({
            "model": model,
            "messages": [
                {"role": "system", "content": system},
                {"role": "user", "content": user},
            ],
            "max_tokens": max_tokens,
            "temperature": 0,
        });
        if self.openrouter && limit == Limit::Word {
            // A one-word answer needs no reasoning, which would spend the
            // few tokens it has.
            body["reasoning"] = serde_json::json!({"effort": "none"});
        }
        body.to_string()
    }
}

impl Model for Endpoint {
    fn ask(&self, model: &str, system: &str, user: &str, limit: Limit) -> Result<Reply, String> {
        let body = self.body(model, system, user, limit);
        let timeout = match limit {
            Limit::Word => WORD_TIMEOUT,
            Limit::Text(_) => TIMEOUT,
        };
        let unreachable = |error: &dyn std::fmt::Display| {
            format!(
                "The provider at {} could not be reached: {error}",
                self.host
            )
        };
        let response = client(self.local)
            .map_err(|error| unreachable(&error))?
            .post(&self.url)
            .bearer_auth(self.key.as_str())
            .header("Content-Type", "application/json")
            .timeout(timeout)
            .body(body)
            .send()
            .map_err(|error| unreachable(&Chain(&error.without_url())))?;
        let text = match response.status().as_u16() {
            200..=299 => response
                .text()
                .map_err(|_| "The provider's answer could not be read".to_owned())?,
            code @ (401 | 403) => {
                return Err(format!("The provider refused the API key (HTTP {code})"));
            }
            429 => return Err(RATE_LIMITED.to_owned()),
            code => return Err(format!("The provider answered HTTP {code} for {model}")),
        };
        parse_reply(&text)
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

/// Reads an OpenAI-style chat completion: the first choice's text and the
/// tokens counted.
pub fn parse_reply(body: &str) -> Result<Reply, String> {
    let json: serde_json::Value = serde_json::from_str(body)
        .map_err(|_| "The provider's answer was not understood".to_owned())?;
    let text = json["choices"][0]["message"]["content"]
        .as_str()
        .ok_or_else(|| "The provider's answer had no text".to_owned())?;
    Ok(Reply {
        text: text.to_owned(),
        tokens: json["usage"]["total_tokens"].as_u64().unwrap_or(0),
    })
}

/// "Test connection": one short question to each model, asked the way the
/// pipeline asks it: one word of the classifier, a short text of the
/// translation model.
pub fn test(model: &dyn Model, config: &Config) -> (Result<(), String>, Usage) {
    let mut usage = Usage::default();
    for (name, limit) in [
        (&config.classifier, Limit::Word),
        (&config.model, Limit::Text(TEST_TOKENS)),
    ] {
        match model.ask(name, "Answer with the word OK.", "OK?", limit) {
            Ok(reply) => {
                usage.calls += 1;
                usage.tokens += reply.tokens;
            }
            Err(error) => return (Err(format!("{name}: {error}")), usage),
        }
    }
    (Ok(()), usage)
}

/// Accepts HTTPS, or HTTP to this computer only. Credentials, a query or a
/// fragment in the URL are refused, so a key cannot ride in it.
pub fn validate_base_url(url: &str) -> Result<(), String> {
    let url = url.trim();
    let Some((scheme, rest)) = url.split_once("://") else {
        return Err("The translation endpoint must start with https://".to_owned());
    };
    if rest.is_empty() || rest.contains(['@', '?', '#']) {
        return Err(
            "The translation endpoint must not hold credentials, a query or a fragment".to_owned(),
        );
    }
    let host = rest.split('/').next().unwrap_or(rest);
    match scheme.to_ascii_lowercase().as_str() {
        "https" => Ok(()),
        "http" if is_loopback(host) => Ok(()),
        "http" => Err("HTTP is allowed only for an endpoint on this computer".to_owned()),
        _ => Err("The translation endpoint must start with https://".to_owned()),
    }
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

/// What is known of the stored key, without the key.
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

/// [`KeyState`] as last read or written off the window's thread.
static KEY_SET: AtomicU8 = AtomicU8::new(0);

/// What is known of the stored key. Never touches the keyring.
pub fn key_state() -> KeyState {
    match KEY_SET.load(Ordering::Relaxed) {
        1 => KeyState::Absent,
        2 => KeyState::Present,
        3 => KeyState::Checking,
        4 => KeyState::Unreadable,
        _ => KeyState::Unknown,
    }
}

/// Forgets what is known, so that the keyring is read again.
pub fn forget_key_state() {
    let _ = KEY_SET.compare_exchange(4, 0, Ordering::Relaxed, Ordering::Relaxed);
}

/// Claims a read of the keyring while nothing is known: true for the
/// caller that should make it.
pub fn claim_key_check() -> bool {
    KEY_SET
        .compare_exchange(0, 3, Ordering::Relaxed, Ordering::Relaxed)
        .is_ok()
}

/// Reads whether a key is stored, for [`key_state`]. Blocks on the
/// keyring: never call it on the window's thread. A keyring that cannot be
/// read is [`KeyState::Unreadable`] until [`forget_key_state`].
pub fn check_key() {
    let state = match api_key() {
        Ok(Some(_)) => 2,
        Ok(None) => 1,
        Err(_) => 4,
    };
    KEY_SET.store(state, Ordering::Relaxed);
}

/// Stores the key and reads it back; an empty one removes the entry.
/// Blocks on the keyring: never call it on the window's thread.
pub fn set_api_key(key: &str) -> Result<()> {
    let entry = entry()?;
    let key = key.trim();
    if key.is_empty() {
        match entry.delete_credential() {
            Ok(()) | Err(keyring_core::Error::NoEntry) => {}
            Err(error) => return Err(error).context("Could not remove the translation API key"),
        }
        KEY_SET.store(1, Ordering::Relaxed);
        return Ok(());
    }
    entry
        .set_secret(key.as_bytes())
        .context("Could not save the translation API key in the OS keyring")?;
    let saved = Zeroizing::new(
        entry
            .get_secret()
            .context("Could not verify the saved translation API key")?,
    );
    ensure!(
        saved.as_slice() == key.as_bytes(),
        "The OS keyring did not keep the translation API key"
    );
    KEY_SET.store(2, Ordering::Relaxed);
    Ok(())
}

/// The stored key, `None` when there is none. Blocks on the keyring.
pub fn api_key() -> Result<Option<Zeroizing<String>>> {
    match entry()?.get_secret() {
        Ok(secret) => {
            let secret = Zeroizing::new(secret);
            let text = std::str::from_utf8(&secret)
                .context("The translation API key in the OS keyring is not text")?;
            Ok(Some(Zeroizing::new(text.to_owned())))
        }
        Err(keyring_core::Error::NoEntry) => Ok(None),
        Err(error) => Err(error).context("Unlock your OS keyring and try again"),
    }
}

fn entry() -> Result<keyring_core::Entry> {
    #[cfg(target_os = "linux")]
    let store = zbus_secret_service_keyring_store::Store::new();
    #[cfg(target_os = "macos")]
    let store = apple_native_keyring_store::keychain::Store::new();
    #[cfg(windows)]
    let store = windows_native_keyring_store::Store::new();
    let store = store.context("Unlock your OS keyring and try again")?;
    store
        .build(SERVICE, IDENTITY, None)
        .context("The OS keyring could not open the translation API key")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoints_need_https_or_this_computer() {
        assert!(validate_base_url("https://openrouter.ai/api/v1").is_ok());
        assert!(validate_base_url("http://localhost:11434/v1").is_ok());
        assert!(validate_base_url("http://127.0.0.1:8080").is_ok());
        assert!(validate_base_url("http://[::1]:8080/v1").is_ok());
        assert!(validate_base_url("http://127.1.2.3/v1").is_ok());
        assert!(validate_base_url("http://LOCALHOST:1234").is_ok());
        assert!(validate_base_url("http://example.com/v1").is_err());
        // Names that only start like this computer's are elsewhere.
        assert!(validate_base_url("http://127.evil.com/v1").is_err());
        assert!(validate_base_url("http://127.0.0.1.evil.com").is_err());
        assert!(validate_base_url("http://localhost.evil.com").is_err());
        assert!(validate_base_url("http://[::2]:8080").is_err());
        assert!(validate_base_url("ftp://example.com").is_err());
        assert!(validate_base_url("openrouter.ai").is_err());
        assert!(validate_base_url("").is_err());
        assert!(validate_base_url("https://user:key@openrouter.ai").is_err());
        assert!(validate_base_url("https://openrouter.ai/v1?key=x").is_err());
        assert!(validate_base_url("https://openrouter.ai/v1#x").is_err());
    }

    #[test]
    fn the_endpoint_joins_its_path_once() {
        let config = Config {
            base_url: " https://openrouter.ai/api/v1/ ".into(),
            classifier: "c".into(),
            model: "m".into(),
        };
        let endpoint = Endpoint::new(&config, Zeroizing::new("k".into())).expect("valid");
        assert_eq!(
            endpoint.url,
            "https://openrouter.ai/api/v1/chat/completions"
        );
    }

    #[test]
    fn one_word_answers_are_short_and_skip_reasoning_on_openrouter() {
        let config = |base_url: &str| Config {
            base_url: base_url.into(),
            classifier: "c".into(),
            model: "m".into(),
        };
        let read = |endpoint: &Endpoint, limit| -> serde_json::Value {
            serde_json::from_str(&endpoint.body("c", "s", "u", limit)).expect("json")
        };
        let openrouter =
            Endpoint::new(&config(DEFAULT), Zeroizing::new("k".into())).expect("valid");
        let word = read(&openrouter, Limit::Word);
        assert_eq!(word["max_tokens"], WORD_TOKENS);
        const { assert!(WORD_TOKENS >= 16) };
        assert_eq!(word["reasoning"]["effort"], "none");
        let text = read(&openrouter, Limit::Text(512));
        assert_eq!(text["max_tokens"], 512);
        assert!(text.get("reasoning").is_none());
        // Other providers may refuse a field they do not know.
        let local = Endpoint::new(
            &config("http://localhost:11434/v1"),
            Zeroizing::new("k".into()),
        )
        .expect("valid");
        assert!(read(&local, Limit::Word).get("reasoning").is_none());
        // This computer is reached without the proxy; anything else through it.
        assert!(local.local && !openrouter.local);
        for url in ["http://127.0.0.1:8080/v1", "http://[::1]:1/v1"] {
            let endpoint = Endpoint::new(&config(url), Zeroizing::new("k".into())).expect("valid");
            assert!(endpoint.local, "{url}");
        }
        // The key never rides in the body.
        assert!(
            !openrouter
                .body("c", "s", "u", Limit::Word)
                .contains("\"k\"")
        );
    }

    #[test]
    fn an_unreachable_provider_is_named_with_its_cause_and_never_the_key() {
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let config = Config {
            base_url: format!("http://127.0.0.1:{port}/v1"),
            classifier: "c".into(),
            model: "m".into(),
        };
        let endpoint = Endpoint::new(&config, Zeroizing::new("secret-key".into())).unwrap();
        for limit in [Limit::Word, Limit::Text(64)] {
            let error = endpoint.ask("m", "s", "u", limit).unwrap_err();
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
        let config = Config {
            base_url: "https://OpenRouter.ai:8443/api/v1".into(),
            classifier: "c".into(),
            model: "m".into(),
        };
        let endpoint = Endpoint::new(&config, Zeroizing::new("k".into())).unwrap();
        assert_eq!(endpoint.host, "openrouter.ai:8443");
    }

    #[test]
    fn replies_read_the_first_choice_and_the_tokens() {
        let reply = parse_reply(
            r#"{"choices":[{"message":{"role":"assistant","content":"Hello"}}],
                "usage":{"prompt_tokens":9,"completion_tokens":3,"total_tokens":12}}"#,
        )
        .expect("parses");
        assert_eq!(
            reply,
            Reply {
                text: "Hello".into(),
                tokens: 12
            }
        );
        assert!(parse_reply(r#"{"error":{"message":"secret echo"}}"#).is_err());
        assert!(parse_reply("<html>").is_err());
        // The body never reaches the error.
        let error = parse_reply(r#"{"choices":[],"echo":"private"}"#).unwrap_err();
        assert!(!error.contains("private"));
    }

    const DEFAULT: &str = super::super::DEFAULT_BASE_URL;

    struct Fails;

    impl Model for Fails {
        fn ask(&self, model: &str, _: &str, _: &str, limit: Limit) -> Result<Reply, String> {
            // Only the classifier is asked for one word, without reasoning.
            assert_eq!(limit == Limit::Word, model == "classifier", "{model}");
            if model == "bad" {
                Err("HTTP 404".into())
            } else {
                Ok(Reply {
                    text: "OK".into(),
                    tokens: 2,
                })
            }
        }
    }

    #[test]
    fn the_connection_test_names_the_model_that_failed() {
        let mut config = Config {
            base_url: "https://x".into(),
            classifier: "classifier".into(),
            model: "bad".into(),
        };
        let (result, usage) = test(&Fails, &config);
        assert_eq!(result, Err("bad: HTTP 404".to_owned()));
        assert_eq!(usage.calls, 1);
        config.model = "translator".into();
        assert_eq!(test(&Fails, &config).0, Ok(()));
    }
}
