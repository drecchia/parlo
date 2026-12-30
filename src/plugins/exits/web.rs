//! `http.fetch`: one request to an address the user typed.
//!
//! It is made once, follows no redirect and keeps no cookie. Where the address
//! leads is looked up here, checked, and connected to as it was checked. What
//! comes back is cut at the size asked for, with every part of the address
//! taken out: a server that says "Cannot POST /hooks/k3y" would tell the plugin
//! what no plugin may know.

use std::future::Future;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use reqwest::header::{CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use reqwest::multipart::{Form, Part};
use reqwest::{Client, Method, Response};

use super::address::{LEADS_INSIDE, Place, Target};
use super::secrets::refused;
use crate::plugins::types::{Body, Error, Fetch, Fetched, FormField, code};

/// Of the blobs of one request together.
pub const MAX_BLOBS: u64 = 64 * 1024 * 1024;
/// Of an answer, and what is read when the plugin does not say.
pub const MAX_ANSWER: u64 = 16 * 1024 * 1024;
const DEFAULT_ANSWER: u64 = 1024 * 1024;
pub const LONGEST: Duration = Duration::from_secs(5 * 60);
const DEFAULT_TIME: Duration = Duration::from_secs(60);
/// To make the connection. Past it nothing was sent.
const CONNECT: Duration = Duration::from_secs(30);

const USER_AGENT: &str = concat!("Parlo/", env!("CARGO_PKG_VERSION"));
const BYTES: &str = "application/octet-stream";
/// Stands where the address was.
const HIDDEN: &[u8] = b"<address>";

const METHODS: [Method; 6] = [
    Method::GET,
    Method::HEAD,
    Method::POST,
    Method::PUT,
    Method::PATCH,
    Method::DELETE,
];

/// Headers the host writes, or that say where and how the request goes.
const HOSTS_OWN: [&str; 15] = [
    "connection",
    "content-length",
    "content-type",
    "cookie",
    "expect",
    "host",
    "keep-alive",
    "proxy-authorization",
    "proxy-connection",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "user-agent",
    "accept-encoding",
];

/// What a request needs of Parlo.
pub trait Outside: Sync {
    /// The proxy for this host, from Settings or the environment; `None` when
    /// it goes directly. An error when there is one that cannot be used: going
    /// directly then would show this computer's address. Never asked about
    /// this computer.
    fn proxy(&self, host: &str) -> Result<Option<reqwest::Proxy>, Error>;

    /// The file of a blob the calling instance holds.
    fn blob(&self, id: &str) -> Result<PathBuf, Error>;

    fn lookup(
        &self,
        name: &str,
        port: u16,
    ) -> impl Future<Output = std::io::Result<Vec<SocketAddr>>> + Send {
        let name = name.to_owned();
        async move { Ok(tokio::net::lookup_host((name, port)).await?.collect()) }
    }
}

/// Makes the request. `stop` ends it, as dropping it does: its cause is over.
/// reqwest's TLS provider has to be there already (`proxy::https_ready`).
pub async fn fetch<O: Outside>(
    target: &Target,
    asked: Fetch,
    outside: &O,
    stop: impl Future<Output = ()>,
) -> Result<Fetched, Error> {
    let time = asked
        .timeout_ms
        .map_or(DEFAULT_TIME, Duration::from_millis)
        .min(LONGEST);
    tokio::select! {
        biased;
        () = stop => Err(cancelled()),
        done = tokio::time::timeout(time, request(target, asked, outside, time)) => {
            done.unwrap_or_else(|_| Err(timed_out()))
        }
    }
}

pub(super) fn cancelled() -> Error {
    Error::new(code::CANCELLED, "what it was for is over")
}

pub(super) fn timed_out() -> Error {
    Error::new(code::TIMED_OUT, "it took too long")
}

async fn request<O: Outside>(
    target: &Target,
    asked: Fetch,
    outside: &O,
    time: Duration,
) -> Result<Fetched, Error> {
    let method = METHODS
        .into_iter()
        .find(|method| method.as_str() == asked.method)
        .ok_or_else(|| wrong("the method is not one of GET, HEAD, POST, PUT, PATCH, DELETE"))?;
    let headers = headers(&asked)?;
    let most = asked
        .max_bytes
        .unwrap_or(DEFAULT_ANSWER)
        .min(MAX_ANSWER)
        .try_into()
        .unwrap_or(usize::MAX);
    let form = match &asked.body {
        Some(Body::Form { form }) => Some(self::form(form, outside).await?),
        _ => None,
    };
    let client = client(target, outside, time).await?;
    let request = client
        .request(method, target.url().clone())
        .headers(headers);
    let request = match (asked.body, form) {
        (_, Some(form)) => request.multipart(form),
        (Some(Body::Json { json }), _) => request
            .header(CONTENT_TYPE, "application/json")
            .body(json.to_string()),
        (Some(Body::Text { text, mime }), _) => request
            .header(CONTENT_TYPE, mime_or_bytes(&mime))
            .body(text),
        _ => request,
    };
    // reqwest's own errors name the address, so none is passed on.
    let response = request.send().await.map_err(|error| {
        if error.is_connect() {
            unreachable()
        } else if error.is_timeout() {
            timed_out()
        } else {
            broken()
        }
    })?;
    read(response, target, most).await
}

fn wrong(message: &str) -> Error {
    Error::new(code::INVALID_PARAMS, message)
}

/// No connection was made: nothing arrived.
fn unreachable() -> Error {
    Error::new(code::UNREACHABLE, "the address could not be reached").retryable()
}

/// It may have arrived.
fn broken() -> Error {
    Error::new(code::FAILED, "the connection ended before the answer did")
}

fn headers(asked: &Fetch) -> Result<HeaderMap, Error> {
    asked
        .headers
        .iter()
        .map(|(name, value)| {
            let name = HeaderName::from_bytes(name.as_bytes())
                .map_err(|_| wrong("a header has a name that is not possible"))?;
            if HOSTS_OWN.contains(&name.as_str()) {
                return Err(wrong(&format!("the header {name} is the host's to write")));
            }
            let value = HeaderValue::from_str(value)
                .map_err(|_| wrong("a header has a value that is not possible"))?;
            Ok((name, value))
        })
        .collect()
}

/// A client for this request alone, that connects only where the address may
/// lead.
async fn client<O: Outside>(target: &Target, outside: &O, time: Duration) -> Result<Client, Error> {
    let builder = Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(CONNECT.min(time))
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .referer(false)
        // Also the environment's, which reqwest would read by itself.
        .no_proxy();
    let host = target.url().host_str().unwrap_or_default();
    let here = target.place() == Place::ThisComputer;
    let proxy = if here { None } else { outside.proxy(host)? };
    let builder = match (proxy, target.name()) {
        // The proxy resolves the name, and looking it up here would tell
        // others what the proxy hides. HTTPS still proves whose server it is.
        (Some(proxy), _) => builder.proxy(proxy),
        (None, None) => builder,
        (None, Some(name)) if here => builder.resolve_to_addrs(name, &target.here()),
        (None, Some(name)) => {
            let found = outside
                .lookup(name, target.port())
                .await
                .map_err(|_| unreachable())?;
            if found.is_empty() {
                return Err(unreachable());
            }
            if !target.may_lead_to(found.iter().map(SocketAddr::ip)) {
                return Err(refused(
                    LEADS_INSIDE,
                    "the address leads to a private place",
                ));
            }
            builder.resolve_to_addrs(name, &found)
        }
    };
    builder
        .build()
        .map_err(|_| Error::new(code::FAILED, "the request could not be prepared"))
}

/// Writes the form. The files are read from the disk while they are sent.
async fn form<O: Outside>(fields: &[FormField], outside: &O) -> Result<Form, Error> {
    let mut form = Form::new();
    let mut total = 0u64;
    for field in fields {
        let (name, part, mime) = match field {
            FormField::Text { name, text, mime } => {
                (name, Part::text(text.clone()), mime.as_deref())
            }
            FormField::File {
                name,
                blob,
                file_name,
                mime,
            } => {
                let gone = |_| Error::new(code::GONE, "a file is no longer there");
                let file = tokio::fs::File::open(outside.blob(blob)?)
                    .await
                    .map_err(gone)?;
                let size = file.metadata().await.map_err(gone)?.len();
                total = total.saturating_add(size);
                if total > MAX_BLOBS {
                    return Err(Error::new(code::TOO_LARGE, "the files are too large"));
                }
                let part = Part::stream_with_length(file, size).file_name(file_name.clone());
                (name, part, Some(mime.as_deref().unwrap_or(BYTES)))
            }
        };
        let part = match mime {
            None => part,
            Some(mime) => part
                .mime_str(mime_or_bytes(mime))
                .map_err(|_| wrong("a part has a type that is not possible"))?,
        };
        form = form.part(name.clone(), part);
    }
    Ok(form)
}

/// `mime` when it is one type with its parameters, on one line. A file's comes
/// from who sent the message.
fn mime_or_bytes(mime: &str) -> &str {
    let token = |text: &str| {
        !text.is_empty()
            && text
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$&-^_.+".contains(&b))
    };
    let essence = mime.split(';').next().unwrap_or_default().trim_end();
    let good = mime.bytes().all(|b| (b' '..=b'~').contains(&b))
        && essence
            .split_once('/')
            .is_some_and(|(kind, subtype)| token(kind) && token(subtype))
        // Its parameters too, as reqwest will read them.
        && Part::text("").mime_str(mime).is_ok();
    if good { mime } else { BYTES }
}

/// Reads the answer up to `most` bytes, once the address is out of it.
async fn read(mut response: Response, target: &Target, most: usize) -> Result<Fetched, Error> {
    let secrets = target.secrets();
    // A secret cut in two would not be recognised, so the cut is made that much
    // before the end of what was read.
    let longest = secrets.first().map_or(0, Vec::len);
    let content_type = response
        .headers()
        .get(CONTENT_TYPE)
        .map(|value| without(value.as_bytes(), &secrets));
    let status = response.status().as_u16();
    let mut body = Vec::new();
    let mut wanted = most.saturating_add(longest);
    let clean = loop {
        let ended = loop {
            if body.len() >= wanted {
                break false;
            }
            match response.chunk().await {
                Ok(Some(part)) => body.extend_from_slice(&part),
                Ok(None) => break true,
                Err(error) if error.is_timeout() => return Err(timed_out()),
                Err(_) => return Err(broken()),
            }
        };
        let mut clean = without(&body, &secrets);
        if ended || clean.len() >= most.saturating_add(longest) {
            clean.truncate(most);
            break clean;
        }
        // The address is longer than what stands for it.
        wanted = body.len() + (most.saturating_add(longest) - clean.len()).max(64 * 1024);
        if body.len() > 2 * MAX_ANSWER as usize {
            return Err(Error::new(code::TOO_LARGE, "the answer is too large"));
        }
    };
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    Ok(Fetched {
        status,
        content_type: content_type.as_deref().map(text),
        body: text(&clean),
    })
}

/// `body` with [`HIDDEN`] in the place of each secret; they come the longest
/// first.
fn without(body: &[u8], secrets: &[Vec<u8>]) -> Vec<u8> {
    let mut starts = [false; 256];
    for secret in secrets {
        starts[usize::from(secret[0])] = true;
    }
    let mut out = Vec::with_capacity(body.len());
    let mut at = 0;
    while at < body.len() {
        let rest = &body[at..];
        let found = starts[usize::from(rest[0])]
            .then(|| secrets.iter().find(|secret| rest.starts_with(secret)))
            .flatten();
        match found {
            Some(secret) => {
                out.extend_from_slice(HIDDEN);
                at += secret.len();
            }
            None => {
                out.push(rest[0]);
                at += 1;
            }
        }
    }
    out
}
