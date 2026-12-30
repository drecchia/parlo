//! Sends what a plugin asks for to a provider of Settings > Providers.
//!
//! The provider's key is read from the keyring here, for one request, and goes
//! only in its header. A plugin sees neither the key nor the endpoint, and an
//! error says nothing of what the provider answered beyond its status.

use std::path::Path;
use std::time::Duration;

use reqwest::StatusCode;
use reqwest::multipart::{Form, Part};
use serde_json::{Value, json};

use super::super::types::{
    ChatRequest, Completion, Error, Post, Posted, Reasoning, Transcript, code,
};
use super::unavailable;
use crate::llm_providers::{self, Kind, Provider, ResolveError, Resolved};

/// The model asked for when the plugin names none.
const DEFAULT_MODEL: &str = "whisper-1";
/// Of a recording. It is held in memory while it is sent.
const MAX_AUDIO: u64 = 64 * 1024 * 1024;
/// Of a provider's answer.
const MAX_ANSWER: usize = 4 * 1024 * 1024;
/// Of what `llm.request` hands on as it is.
const MAX_POSTED: usize = 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(120);
const MAX_TIMEOUT: Duration = Duration::from_secs(600);
/// The longest a plugin has a transcription take.
const MAX_TRANSCRIPTION: Duration = Duration::from_secs(300);

/// Transcribes the file at `path`. Dropped, it stops the request.
pub(super) async fn transcribe(
    provider: Provider,
    model: &str,
    options: Option<&Value>,
    path: &Path,
) -> Result<Transcript, Error> {
    let audio = read(path).await?;
    let resolved = resolve(provider).await?;
    let model = match model.trim() {
        "" => DEFAULT_MODEL,
        model => model,
    };
    // The file's own name could say who sent it, or when.
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("ogg");
    let mut form = Form::new().text("model", model.to_owned()).part(
        "file",
        Part::bytes(audio).file_name(format!("audio.{extension}")),
    );
    for name in ["language", "prompt"] {
        if let Some(value) = options.and_then(|options| options.get(name)?.as_str()) {
            form = form.text(name, value.to_owned());
        }
    }
    let timeout = options.and_then(|options| options.get("timeout-ms")?.as_u64());
    let timeout = timeout.map_or(TIMEOUT, |ms| {
        Duration::from_millis(ms.max(1)).min(MAX_TRANSCRIPTION)
    });
    let mut post = client(&resolved, timeout)?
        .post(format!("{}/audio/transcriptions", resolved.endpoint))
        .multipart(form);
    if let Some(key) = &resolved.api_key {
        post = post.bearer_auth(key.as_str());
    }
    let response = post.send().await.map_err(|error| unreached(&error))?;
    let status = response.status();
    if !status.is_success() {
        return Err(refused(status, retry_after(response.headers())));
    }
    text(&answer(response).await?)
}

async fn resolve(provider: Provider) -> Result<Resolved, Error> {
    // The keyring blocks.
    let resolved = tokio::task::spawn_blocking(move || llm_providers::resolve_provider(&provider))
        .await
        .map_err(|_| unavailable("the provider's key could not be read"))?
        .map_err(|error| unresolved(&error))?;
    let local_network = resolved.kind == Kind::Local && resolved.api_key.is_none();
    llm_providers::validate_endpoint(&resolved.endpoint, local_network)
        .map_err(|problem| Error::new(code::FAILED, problem))?;
    Ok(resolved)
}

/// Asks a model for a completion.
pub(super) async fn chat(provider: Provider, asked: ChatRequest) -> Result<Completion, Error> {
    let resolved = resolve(provider).await?;
    let ChatRequest {
        model,
        messages,
        options,
        ..
    } = asked;
    let mut body = json!({ "model": model, "messages": messages });
    if let Some(most) = options.max_tokens {
        body["max_tokens"] = most.into();
    }
    if let Some(temperature) = options.temperature {
        body["temperature"] = temperature.into();
    }
    // Other services may refuse a field they do not know.
    if options.reasoning == Some(Reasoning::None) && resolved.kind == Kind::OpenRouter {
        body["reasoning"] = json!({ "effort": "none" });
    }
    let url = format!("{}/chat/completions", resolved.endpoint);
    let answer = post(&resolved, url, &body, &model, options.timeout_ms).await?;
    completion(&answer)
}

fn completion(answer: &[u8]) -> Result<Completion, Error> {
    let not_understood = || Error::new(code::FAILED, "The provider's answer was not understood");
    let json: Value = serde_json::from_slice(answer).map_err(|_| not_understood())?;
    let message = json
        .pointer("/choices/0/message")
        .ok_or_else(not_understood)?;
    Ok(Completion {
        text: message["content"].as_str().unwrap_or_default().to_owned(),
        tokens: json["usage"]["total_tokens"].as_u64().unwrap_or(0),
    })
}

/// Posts JSON to a path of the provider's origin, one the manifest names.
pub(super) async fn request(provider: Provider, asked: Post) -> Result<Posted, Error> {
    let resolved = resolve(provider).await?;
    let origin = llm_providers::origin(&resolved.endpoint);
    let model = asked.body["model"].as_str().unwrap_or_default().to_owned();
    let url = format!("{origin}{}", asked.path);
    let answer = post(
        &resolved,
        url,
        &asked.body,
        &model,
        asked.options.timeout_ms,
    )
    .await?;
    if answer.len() > MAX_POSTED {
        return Err(Error::new(code::TOO_LARGE, "the answer is too large"));
    }
    let body = String::from_utf8(answer).map_err(|_| unread())?;
    Ok(Posted { body })
}

async fn post(
    resolved: &Resolved,
    url: String,
    body: &Value,
    model: &str,
    timeout_ms: Option<u64>,
) -> Result<Vec<u8>, Error> {
    let timeout = timeout_ms.map_or(TIMEOUT, Duration::from_millis);
    let mut post = client(resolved, timeout.min(MAX_TIMEOUT))?
        .post(url)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(body.to_string());
    if let Some(key) = &resolved.api_key {
        post = post.bearer_auth(key.as_str());
    }
    let response = post
        .send()
        .await
        .map_err(|error| not_reached(resolved, &error))?;
    let status = response.status();
    if !status.is_success() {
        return Err(answered(status, model, retry_after(response.headers())));
    }
    answer(response)
        .await
        .map_err(|error| match error.code.as_str() {
            code::TOO_LARGE => error,
            _ => unread(),
        })
}

fn unread() -> Error {
    Error::new(code::FAILED, "The provider's answer could not be read")
}

/// The provider's own words are in none of these: they could hold the text, or
/// the key.
pub(crate) fn answered(status: StatusCode, model: &str, retry_after_ms: Option<u64>) -> Error {
    let number = status.as_u16();
    let (code, message) = match number {
        401 | 403 => (
            code::FAILED,
            format!("The provider refused the API key (HTTP {number})"),
        ),
        429 => (
            code::RATE_LIMITED,
            "The provider is limiting requests (HTTP 429). Try again later.".to_owned(),
        ),
        _ => (
            code::FAILED,
            format!("The provider answered HTTP {number} for {model}"),
        ),
    };
    Error {
        retryable: number == 429 || status.is_server_error(),
        retry_after_ms,
        detail: Some(json!({ "status": number, "model": model })),
        ..Error::new(code, message)
    }
}

fn not_reached(resolved: &Resolved, error: &reqwest::Error) -> Error {
    // reqwest's own text names the whole address; what is under it says why.
    let mut cause: &dyn std::error::Error = error;
    while let Some(under) = cause.source() {
        cause = under;
    }
    let cause = if error.is_timeout() {
        "it took too long to answer".to_owned()
    } else {
        cause.to_string()
    };
    let url = reqwest::Url::parse(&resolved.endpoint).ok();
    let host = url
        .as_ref()
        .and_then(reqwest::Url::host_str)
        .unwrap_or_default();
    let port = url.as_ref().and_then(reqwest::Url::port);
    let host = port.map_or_else(|| host.to_owned(), |port| format!("{host}:{port}"));
    Error {
        detail: Some(json!({ "host": host, "cause": cause })),
        ..Error::new(
            code::UNAVAILABLE,
            format!("The provider at {host} could not be reached: {cause}"),
        )
        .retryable()
    }
}

async fn read(path: &Path) -> Result<Vec<u8>, Error> {
    let gone = |_| Error::new(code::GONE, "the file is no longer there");
    let size = tokio::fs::metadata(path).await.map_err(gone)?.len();
    if size > MAX_AUDIO {
        return Err(Error::new(code::TOO_LARGE, "the recording is too large"));
    }
    tokio::fs::read(path).await.map_err(gone)
}

fn client(resolved: &Resolved, timeout: Duration) -> Result<reqwest::Client, Error> {
    let prepare = || Error::new(code::FAILED, "the request could not be prepared");
    crate::proxy::https_ready();
    let builder = reqwest::Client::builder()
        .timeout(timeout)
        // The audio goes to the endpoint the user entered and nowhere else.
        .redirect(reqwest::redirect::Policy::none());
    let builder = if is_this_computer(&resolved.endpoint) {
        builder.no_proxy()
    } else {
        match crate::proxy::reqwest_proxy().map_err(|_| prepare())? {
            Some(proxy) => builder.proxy(proxy),
            None => builder,
        }
    };
    builder.build().map_err(|_| prepare())
}

fn is_this_computer(endpoint: &str) -> bool {
    reqwest::Url::parse(endpoint).is_ok_and(|url| {
        url.host_str().is_some_and(|host| {
            host == "localhost"
                || host
                    .trim_matches(['[', ']'])
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|address| address.is_loopback())
        })
    })
}

fn unresolved(error: &ResolveError) -> Error {
    let code = match error {
        ResolveError::Unknown => code::PROVIDER_UNKNOWN,
        ResolveError::NoKey => code::NO_KEY,
        ResolveError::KeyForOtherEndpoint => code::KEY_OTHER_ORIGIN,
        ResolveError::Keyring(_) => code::KEYRING_UNAVAILABLE,
    };
    Error::new(code, error.message())
}

/// reqwest's own text names the endpoint, so it stays out.
fn unreached(error: &reqwest::Error) -> Error {
    if error.is_timeout() {
        unavailable("the provider took too long to answer")
    } else {
        Error::new(code::OFFLINE, "the provider could not be reached").retryable()
    }
}

/// Answers in the place of every provider, for `parlo plugin test`.
pub(crate) type StandIn = Box<dyn Fn() -> Result<Transcript, Refusal> + Send + Sync>;

/// A provider's status that is no success.
pub(crate) struct Refusal {
    pub status: u16,
    pub retry_after_ms: Option<u64>,
}

impl Refusal {
    fn code(&self) -> StatusCode {
        StatusCode::from_u16(self.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
    }

    /// What a plugin hears of it from `llm.transcribe`.
    pub(super) fn of_audio(&self) -> Error {
        refused(self.code(), self.retry_after_ms)
    }

    /// The same from `llm.chat` and `llm.request`.
    pub(super) fn of_model(&self, model: &str) -> Error {
        answered(self.code(), model, self.retry_after_ms)
    }
}

fn refused(status: StatusCode, retry_after_ms: Option<u64>) -> Error {
    let message = format!("the provider answered with HTTP {}", status.as_u16());
    match status {
        StatusCode::TOO_MANY_REQUESTS => Error {
            retry_after_ms,
            ..Error::new(code::RATE_LIMITED, message).retryable()
        },
        StatusCode::PAYLOAD_TOO_LARGE => Error::new(code::TOO_LARGE, message),
        _ if status.is_server_error() => Error {
            retry_after_ms,
            ..unavailable(&message)
        },
        _ => Error::new(code::FAILED, message),
    }
}

/// How long the provider asks to wait, when it says so in seconds.
fn retry_after(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    let seconds: u64 = headers
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse()
        .ok()?;
    seconds.checked_mul(1000)
}

async fn answer(mut response: reqwest::Response) -> Result<Vec<u8>, Error> {
    let mut body = Vec::new();
    while let Some(part) = response.chunk().await.map_err(|error| unreached(&error))? {
        if body.len() + part.len() > MAX_ANSWER {
            return Err(Error::new(code::TOO_LARGE, "the answer is too large"));
        }
        body.extend_from_slice(&part);
    }
    Ok(body)
}

/// The text of an answer, which never ends up in an error.
fn text(body: &[u8]) -> Result<Transcript, Error> {
    let transcript: Transcript = serde_json::from_slice(body).map_err(|_| {
        Error::new(
            code::FAILED,
            "The transcription response was not understood",
        )
    })?;
    let text = transcript.text.trim();
    if text.is_empty() {
        // So a plugin knows silence from a failure, in a file of many parts.
        return Err(Error {
            detail: Some(json!({ "empty": true })),
            ..Error::new(code::FAILED, "The transcription came back empty")
        });
    }
    Ok(Transcript {
        text: text.to_owned(),
    })
}
