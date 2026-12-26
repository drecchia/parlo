//! The chosen provider's chat endpoint, and the old key's removal.
//!
//! The endpoint and its key are a provider of Settings > Providers
//! ([`crate::llm_providers`]), resolved on the worker's blocking tasks, never
//! on the window's thread. Every provider speaks OpenAI's
//! `POST /chat/completions`, so OpenRouter, OpenAI and a local server work
//! alike. Every request goes through one shared client (`client`): the
//! Settings proxy, except to this computer, which it reaches directly, so the
//! key never crosses a proxy in plain HTTP; and the system's trust store
//! (rustls-platform-verifier, as reqwest's other clients here), with
//! Mozilla's roots added, so a CA the system trusts (a company's, an
//! antivirus's HTTPS inspection) is trusted here too. The key travels only in
//! the `Authorization` header: it is never in a URL, an error or a log line,
//! and a provider's error body is never echoed either.

use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use anyhow::{Context, Result};
use keyring_core::api::CredentialStoreApi;
use zeroize::Zeroizing;

use super::{Config, Limit, Model, NO_PROVIDER, RATE_LIMITED, Reply, Usage};
use crate::llm_providers::{self, Kind, Resolved};

/// Keyring service shared with the archive key.
const SERVICE: &str = "rocks.zapfast.ZapFast";
/// The keyring identity of the key this feature kept of its own before the
/// providers: a fixed name, never user content. Only ever deleted now.
const LEGACY_IDENTITY: &str = "translation-api-key";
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
    /// `None` for a local server saved without one.
    key: Option<Zeroizing<String>>,
    /// OpenRouter takes a `reasoning` setting other providers may refuse.
    openrouter: bool,
    /// On this computer: reached without the proxy.
    local: bool,
    /// The host and port, lower case, named when it cannot be reached.
    host: String,
}

impl Endpoint {
    /// The configured provider's endpoint, with the key saved for it. Blocks
    /// on the keyring: never call it on the window's thread. The errors are
    /// [`NO_PROVIDER`] and [`llm_providers::ResolveError::message`], in
    /// English for [`super::i18n::error_text`].
    pub fn resolve(config: &Config) -> Result<Self, String> {
        let provider = config.provider.as_ref().ok_or(NO_PROVIDER)?;
        llm_providers::resolve_provider(provider)
            .map(Self::new)
            .map_err(|error| error.message().to_owned())
    }

    /// The endpoint of a resolved provider, with its path joined once.
    pub fn new(resolved: Resolved) -> Self {
        let base = resolved.endpoint.trim().trim_end_matches('/');
        let rest = base.split_once("://").map(|(_, rest)| rest).unwrap_or(base);
        let host = rest.split('/').next().unwrap_or(rest).to_ascii_lowercase();
        Self {
            url: format!("{base}/chat/completions"),
            openrouter: resolved.kind == Kind::OpenRouter
                || base
                    .to_ascii_lowercase()
                    .starts_with("https://openrouter.ai/"),
            local: is_loopback(&host),
            host,
            key: resolved.api_key,
        }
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
        let mut request = client(self.local)
            .map_err(|error| unreachable(&error))?
            .post(&self.url);
        if let Some(key) = &self.key {
            request = request.bearer_auth(key.as_str());
        }
        let response = request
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
    let clients = &mut *clients;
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
    } else if let Some(proxy) = &clients.proxy {
        // Refused, never sent directly, over a proxy reqwest cannot use.
        builder.proxy(
            reqwest::Proxy::all(proxy.url())
                .map_err(|_| "The proxy in Settings cannot be used".to_owned())?,
        )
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

/// Deletes the key this feature kept in the OS keyring before the
/// providers, if it is still there. Blocks on the keyring: never call it on
/// the window's thread.
pub fn remove_legacy_key() -> Result<()> {
    #[cfg(target_os = "linux")]
    let store = zbus_secret_service_keyring_store::Store::new();
    #[cfg(target_os = "macos")]
    let store = apple_native_keyring_store::keychain::Store::new();
    #[cfg(windows)]
    let store = windows_native_keyring_store::Store::new();
    let entry = store
        .context("Unlock your OS keyring and try again")?
        .build(SERVICE, LEGACY_IDENTITY, None)
        .context("The OS keyring could not open the translation API key")?;
    match entry.delete_credential() {
        Ok(()) | Err(keyring_core::Error::NoEntry) => Ok(()),
        Err(error) => Err(error).context("Could not remove the translation API key"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A resolved provider, as `llm_providers::resolve_provider` hands it out.
    fn resolved(kind: Kind, endpoint: &str, key: Option<&str>) -> Resolved {
        Resolved {
            id: llm_providers::ProviderId::new(),
            name: "p".into(),
            kind,
            endpoint: endpoint.into(),
            api_key: key.map(|key| Zeroizing::new(key.into())),
        }
    }

    fn config(provider: Option<llm_providers::Provider>) -> Config {
        Config {
            provider,
            classifier: "c".into(),
            model: "m".into(),
        }
    }

    #[test]
    fn the_endpoint_joins_its_path_once() {
        let endpoint = Endpoint::new(resolved(
            Kind::OpenRouter,
            "https://openrouter.ai/api/v1/",
            Some("k"),
        ));
        assert_eq!(
            endpoint.url,
            "https://openrouter.ai/api/v1/chat/completions"
        );
    }

    #[test]
    fn without_a_provider_nothing_is_asked() {
        let error = Endpoint::resolve(&config(None)).err().expect("refused");
        assert_eq!(error, NO_PROVIDER);
    }

    #[test]
    fn a_provider_without_its_key_says_why() {
        // Never saved in the keyring (tests keep keys in memory): an OpenAI
        // provider needs one.
        let provider = llm_providers::Provider {
            id: llm_providers::ProviderId::new(),
            name: "Work".into(),
            kind: Kind::OpenAi,
            endpoint: "https://api.openai.com/v1".into(),
        };
        let error = Endpoint::resolve(&config(Some(provider)))
            .err()
            .expect("refused");
        assert_eq!(error, llm_providers::NO_KEY);
        // A local server needs none: it is asked without one.
        let local = llm_providers::Provider {
            id: llm_providers::ProviderId::new(),
            name: "Ollama".into(),
            kind: Kind::Local,
            endpoint: "http://localhost:11434/v1".into(),
        };
        let endpoint = Endpoint::resolve(&config(Some(local))).expect("resolved");
        assert!(endpoint.key.is_none() && endpoint.local);
    }

    #[test]
    fn one_word_answers_are_short_and_skip_reasoning_on_openrouter() {
        let read = |endpoint: &Endpoint, limit| -> serde_json::Value {
            serde_json::from_str(&endpoint.body("c", "s", "u", limit)).expect("json")
        };
        let openrouter = Endpoint::new(resolved(
            Kind::OpenRouter,
            "https://openrouter.ai/api/v1",
            Some("k"),
        ));
        let word = read(&openrouter, Limit::Word);
        assert_eq!(word["max_tokens"], WORD_TOKENS);
        const { assert!(WORD_TOKENS >= 16) };
        assert_eq!(word["reasoning"]["effort"], "none");
        let text = read(&openrouter, Limit::Text(512));
        assert_eq!(text["max_tokens"], 512);
        assert!(text.get("reasoning").is_none());
        // An OpenRouter provider behind a gateway of another address still
        // takes it; a provider of another kind at OpenRouter's address too.
        let gateway = Endpoint::new(resolved(
            Kind::OpenRouter,
            "https://gateway.example.com/v1",
            Some("k"),
        ));
        assert!(gateway.openrouter);
        let compatible = Endpoint::new(resolved(
            Kind::Local,
            "https://openrouter.ai/api/v1",
            Some("k"),
        ));
        assert!(compatible.openrouter);
        // Other providers may refuse a field they do not know.
        let local = Endpoint::new(resolved(Kind::Local, "http://localhost:11434/v1", None));
        assert!(read(&local, Limit::Word).get("reasoning").is_none());
        // This computer is reached without the proxy; anything else through it.
        assert!(local.local && !openrouter.local);
        for url in ["http://127.0.0.1:8080/v1", "http://[::1]:1/v1"] {
            let endpoint = Endpoint::new(resolved(Kind::Local, url, None));
            assert!(endpoint.local, "{url}");
        }
        for url in ["http://192.168.0.2:8080/v1", "http://127.evil.com/v1"] {
            let endpoint = Endpoint::new(resolved(Kind::Local, url, None));
            assert!(!endpoint.local, "{url}");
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
        let endpoint = Endpoint::new(resolved(
            Kind::Local,
            &format!("http://127.0.0.1:{port}/v1"),
            Some("secret-key"),
        ));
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
        let endpoint = Endpoint::new(resolved(
            Kind::Grok,
            "https://OpenRouter.ai:8443/api/v1",
            Some("k"),
        ));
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
            provider: None,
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
