//! The requests to the provider chosen in Settings > Providers.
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
//! line, and a provider's error body is never echoed either.
//!
//! The endpoint and its key come from [`crate::llm_providers`]: the key is
//! read from the OS keyring only on the worker's blocking task
//! ([`Endpoint::of`]), and only when it was saved for the endpoint's origin
//! (scheme, host and port), so a key is never sent to an endpoint it was not
//! saved for. The Decisions API is on that same origin.

use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use zeroize::Zeroizing;

use super::{Decide, Model, Purpose, Reply, Target};
use crate::llm_providers;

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
    /// `None` for a local server without one.
    key: Option<Zeroizing<String>>,
    /// On this computer: reached without the proxy.
    local: bool,
    /// The host and port, named when it cannot be reached.
    host: String,
}

impl Endpoint {
    /// Checks the URL as Settings > Providers does (plain HTTP to the local
    /// network only without a key) and joins the endpoint's path to it.
    pub fn new(base_url: &str, key: Option<Zeroizing<String>>) -> Result<Self, String> {
        llm_providers::validate_endpoint(base_url, key.is_none())
            .map_err(|error| error.to_owned())?;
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

    /// The endpoint of `target`'s provider with the key saved for it
    /// ([`llm_providers::resolve_provider`]). Blocks on the keyring. Its
    /// errors are [`llm_providers::ResolveError`]'s messages, in English.
    pub fn of(target: &Target) -> Result<Self, String> {
        let provider = target
            .provider
            .as_ref()
            .map_err(|error| (*error).to_owned())?;
        let resolved = llm_providers::resolve_provider(provider)
            .map_err(|error| error.message().to_owned())?;
        Self::new(&resolved.endpoint, resolved.api_key)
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
        let mut request = client(self.local)
            .map_err(|error| unreachable(&error))?
            .post(url);
        if let Some(key) = &self.key {
            request = request.bearer_auth(key.as_str());
        }
        let response = request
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
            Some(Zeroizing::new("secret-key".into())),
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
            Some(Zeroizing::new("k".into())),
        )
        .unwrap();
        assert_eq!(endpoint.host, "openrouter.ai:8443");
    }

    #[test]
    fn only_https_or_this_computer_is_accepted() {
        let key = || Some(Zeroizing::new("k".into()));
        assert!(Endpoint::new("https://openrouter.ai/api/v1", key()).is_ok());
        assert!(Endpoint::new("http://localhost:11434/v1", key()).is_ok());
        assert!(Endpoint::new("http://[::1]:8080/v1", key()).is_ok());
        assert!(Endpoint::new("http://example.com/v1", key()).is_err());
        assert!(Endpoint::new("https://user:pw@example.com", key()).is_err());
        assert!(Endpoint::new("https://example.com/v1?key=x", key()).is_err());
        assert!(Endpoint::new("ftp://example.com", key()).is_err());
        assert!(Endpoint::new("http://127.evil.com/v1", key()).is_err());
        // A key never crosses the network in plain HTTP; a keyless local
        // server on it may be reached, as Settings > Providers allows.
        assert!(Endpoint::new("http://192.168.1.5:11434/v1", key()).is_err());
        let keyless = Endpoint::new("http://192.168.1.5:11434/v1", None).unwrap();
        assert!(keyless.key.is_none());
    }

    #[test]
    fn the_provider_chosen_is_resolved_with_its_key() {
        let mut provider = llm_providers::Provider {
            endpoint: "https://openrouter.ai/api/v1".into(),
            kind: llm_providers::Kind::OpenRouter,
            ..Default::default()
        };
        let target = |provider: &llm_providers::Provider| Target {
            provider: Ok(provider.clone()),
            model: "m".into(),
        };
        let error = |target: &Target| Endpoint::of(target).err().unwrap();
        assert_eq!(error(&target(&provider)), llm_providers::NO_KEY);
        llm_providers::keys::save(&provider.id, &provider.origin(), "sk-1").unwrap();
        let endpoint = Endpoint::of(&target(&provider)).unwrap();
        assert_eq!(endpoint.key.as_deref().map(String::as_str), Some("sk-1"));
        assert_eq!(
            endpoint.decisions,
            "https://openrouter.ai/api/alpha/decisions"
        );
        provider.endpoint = "https://other.example/v1".into();
        assert_eq!(error(&target(&provider)), llm_providers::KEY_ELSEWHERE);
        let none = Target {
            provider: Err(super::super::NO_PROVIDER),
            model: "m".into(),
        };
        assert_eq!(error(&none), super::super::NO_PROVIDER);
        llm_providers::keys::delete(&provider.id).unwrap();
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
        let endpoint = Endpoint::new(
            "https://openrouter.ai/api/v1/",
            Some(Zeroizing::new("k".into())),
        )
        .unwrap();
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
        let local =
            Endpoint::new("http://localhost:1234/v1", Some(Zeroizing::new("k".into()))).unwrap();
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
