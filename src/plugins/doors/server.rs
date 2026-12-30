//! The HTTP side of a listener: who is let in, and what the others are told.

use std::convert::Infallible;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::{Arc, PoisonError, RwLock, Weak};
use std::task::{Context, Poll};
use std::time::Duration;

use http::request::Parts;
use http::uri::Authority;
use http::{HeaderName, HeaderValue, Method, Request, Response, StatusCode, header};
use http_body_util::{BodyExt as _, Full};
use hyper::body::{Body, Bytes};
use serde_json::json;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::{Semaphore, oneshot};
use zeroize::Zeroizing;

use super::super::engine::Kind;
use super::super::host::Shared;
use super::super::manifest::doors::Listener;
use super::super::types::{HttpRequest, HttpResponse};
use super::seats::{LetIn, Seats};

/// Requests of a listener that are open at once; the next wait.
const OPEN: usize = 32;
/// What is read of a body before the plugin asks for more.
const AHEAD: usize = 64 << 10;
/// How long a client may take to say what it wants.
const HEADERS: Duration = Duration::from_secs(30);
/// How long a client may send nothing of its request, or take nothing of its
/// answer. The plugin may take as long as it needs.
const STALLED: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 60 });

pub(in crate::plugins) type Answer = Response<Full<Bytes>>;

/// Why a request is turned away.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Refused {
    Unauthorized,
    Forbidden,
    TooLarge,
    Unavailable,
}

impl Refused {
    /// As the manifest names it.
    fn name(self) -> &'static str {
        match self {
            Self::Unauthorized => "unauthorized",
            Self::Forbidden => "forbidden",
            Self::TooLarge => "too-large",
            Self::Unavailable => "unavailable",
        }
    }

    fn status(self) -> StatusCode {
        match self {
            Self::Unauthorized => StatusCode::UNAUTHORIZED,
            Self::Forbidden => StatusCode::FORBIDDEN,
            Self::TooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            Self::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
        }
    }

    fn message(self) -> &'static str {
        match self {
            Self::Unauthorized => "Send the token as `Authorization: Bearer <token>`.",
            Self::Forbidden => "The Host or Origin header is not one this address takes.",
            Self::TooLarge => "The request is too large.",
            Self::Unavailable => "Parlo is locked, or the plugin does not answer. Try again.",
        }
    }
}

/// One listener, and who may use it.
pub struct Gate {
    shared: Weak<Shared>,
    plugin: String,
    listener: Listener,
    bound: SocketAddr,
    /// None while the user does without it.
    token: RwLock<Option<Zeroizing<String>>>,
    room: Semaphore,
}

impl Gate {
    pub(in crate::plugins) fn new(
        shared: &Arc<Shared>,
        plugin: &str,
        listener: Listener,
        bound: SocketAddr,
        token: Option<Zeroizing<String>>,
    ) -> Self {
        Self {
            shared: Arc::downgrade(shared),
            plugin: plugin.to_owned(),
            listener,
            bound,
            token: RwLock::new(token),
            room: Semaphore::new(OPEN),
        }
    }

    pub(in crate::plugins) fn bound(&self) -> SocketAddr {
        self.bound
    }

    /// Whether it is this listener still, with or without a token as before.
    pub(super) fn fits(&self, listener: &Listener, waived: bool) -> bool {
        self.listener == *listener && self.token().is_none() == waived
    }

    pub(super) fn token(&self) -> Option<Zeroizing<String>> {
        let token = self.token.read().unwrap_or_else(PoisonError::into_inner);
        token.clone()
    }

    pub(super) fn set_token(&self, token: Zeroizing<String>) {
        let mut kept = self.token.write().unwrap_or_else(PoisonError::into_inner);
        *kept = Some(token);
    }

    /// Answers one request. Dropped, whoever asked has gone.
    pub(in crate::plugins) async fn answer<B>(&self, request: Request<B>) -> Answer
    where
        B: Body<Data = Bytes> + Unpin,
    {
        let (parts, body) = request.into_parts();
        let public = self.is_public(&parts);
        if !self.is_our_name(&parts) {
            return self.refuse(Refused::Forbidden);
        }
        let origin = parts.headers.get(header::ORIGIN);
        // Without a token nothing tells a page from a program of this computer,
        // and the user let in only those.
        let waived = !public && self.token().is_none();
        if waived && is_of_a_page(&parts) {
            return self.refuse(Refused::Forbidden);
        }
        let page = origin.filter(|_| !waived);
        let page = page.and_then(|origin| self.listed(origin));
        if let Some(page) = &page
            && parts.method == Method::OPTIONS
            && parts
                .headers
                .contains_key(header::ACCESS_CONTROL_REQUEST_METHOD)
        {
            return allowed(page);
        }
        if !public {
            if origin.is_some_and(|origin| page.is_none() && !self.is_ours(origin)) {
                return self.refuse(Refused::Forbidden);
            }
            if !self.has_token(&parts) {
                return self.refuse(Refused::Unauthorized);
            }
            if let Some(let_in) = parts.extensions.get::<LetIn>() {
                let_in.set();
            }
        }
        let mut answer = self.ask(parts, body, public).await;
        if let Some(page) = page {
            let headers = answer.headers_mut();
            headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, page);
            headers.append(header::VARY, HeaderValue::from_static("Origin"));
        }
        answer
    }

    /// Hands the plugin a request that was let in.
    async fn ask<B>(&self, parts: Parts, mut body: B, public: bool) -> Answer
    where
        B: Body<Data = Bytes> + Unpin,
    {
        let most = self.listener.body_max;
        if body.size_hint().lower() > most {
            return self.refuse(Refused::TooLarge);
        }
        let Some(shared) = self.shared.upgrade() else {
            return self.refuse(Refused::Unavailable);
        };
        if shared.is_shut(&self.plugin) {
            return self.refuse(Refused::Unavailable);
        }
        let Some(live) = shared.live(&self.plugin) else {
            return self.refuse(Refused::Unavailable);
        };
        // It is never closed.
        let Ok(_room) = self.room.acquire().await else {
            return self.refuse(Refused::Unavailable);
        };
        let payload = json!(HttpRequest {
            listener: self.listener.id.clone(),
            method: parts.method.as_str().to_owned(),
            path: parts.uri.path().to_owned(),
            query: parts.uri.query().unwrap_or_default().to_owned(),
            headers: headers(&parts),
        });
        let (sender, input) = async_channel::bounded::<Vec<u8>>(1);
        let asked = shared.ask(&live, Kind::Http, payload, Box::pin(input), None);
        let Ok((asked, answered)) = asked else {
            return self.refuse(Refused::Unavailable);
        };
        // While they wait, nothing here keeps the host.
        drop((shared, live));
        let reading = async {
            let mut read: u64 = 0;
            loop {
                let Ok(frame) = tokio::time::timeout(STALLED, body.frame()).await else {
                    return Refused::Unavailable;
                };
                match frame {
                    Some(Ok(frame)) => {
                        let Ok(data) = frame.into_data() else {
                            continue;
                        };
                        read += data.len() as u64;
                        if read > most {
                            return Refused::TooLarge;
                        }
                        // One that reads no further is still to answer.
                        let _ = sender.send(data.into()).await;
                    }
                    Some(Err(_)) => return Refused::Unavailable,
                    None => {
                        sender.close();
                        std::future::pending::<()>().await;
                    }
                }
            }
        };
        let said = tokio::select! {
            biased;
            said = answered => said,
            refused = reading => {
                // Before the body ends for the plugin: it takes no half for the
                // whole.
                drop(asked);
                sender.close();
                return self.refuse(refused);
            }
        };
        drop(asked);
        let said = said.ok().and_then(Result::ok);
        let answer = said.and_then(|said| serde_json::from_str::<HttpResponse>(&said).ok());
        answer
            .and_then(|answer| response(answer, public))
            .unwrap_or_else(|| self.refuse(Refused::Unavailable))
    }

    /// The method and the path are compared as they came, but for the slashes at
    /// the ends, as the plugin finds its own route.
    fn is_public(&self, parts: &Parts) -> bool {
        let path = parts.uri.path().trim_matches('/');
        let mut public = self.listener.public.iter();
        public.any(|(method, route)| parts.method == method.as_str() && route == path)
    }

    /// Whether the request names this address: a page whose own name leads here
    /// (DNS rebinding) says that name.
    fn is_our_name(&self, parts: &Parts) -> bool {
        // Every address of the computer reaches it, and only the user knows
        // them all, and the names they have. The token stands guard.
        if self.bound.ip().is_unspecified() {
            return true;
        }
        let mut hosts = parts.headers.get_all(header::HOST).iter();
        let host = match (hosts.next(), hosts.next()) {
            (Some(host), None) => host.to_str().ok(),
            _ => None,
        };
        let named = host.and_then(|host| host.parse::<Authority>().ok());
        named.is_some_and(|named| self.is_here(&named))
            && parts
                .uri
                .authority()
                .is_none_or(|authority| self.is_here(authority))
    }

    fn is_here(&self, named: &Authority) -> bool {
        if named.as_str().contains('@') {
            return false;
        }
        let host = named.host();
        let host = host
            .strip_prefix('[')
            .and_then(|host| host.strip_suffix(']'))
            .unwrap_or(host);
        host.eq_ignore_ascii_case("localhost")
            || host
                .parse::<IpAddr>()
                .is_ok_and(|ip| ip.is_loopback() || ip == self.bound.ip())
    }

    /// Whether a page this listener itself gave out asks.
    fn is_ours(&self, origin: &HeaderValue) -> bool {
        let named = origin.to_str().ok();
        let named = named.and_then(|origin| origin.strip_prefix("http://"));
        let named = named.and_then(|named| named.parse::<Authority>().ok());
        named.is_some_and(|named| {
            self.is_here(&named) && named.port_u16().unwrap_or(80) == self.bound.port()
        })
    }

    /// The origin, if the manifest lets its pages ask.
    fn listed(&self, origin: &HeaderValue) -> Option<HeaderValue> {
        let named = origin.to_str().ok()?.to_ascii_lowercase();
        let known = self.listener.origins.contains(&named);
        known.then(|| origin.clone())
    }

    fn has_token(&self, parts: &Parts) -> bool {
        let token = self.token.read().unwrap_or_else(PoisonError::into_inner);
        let Some(token) = &*token else {
            return true;
        };
        let sent = parts.headers.get(header::AUTHORIZATION);
        sent.and_then(|value| value.to_str().ok())
            .and_then(bearer)
            .is_some_and(|sent| same(sent.as_bytes(), token.as_bytes()))
    }

    fn refuse(&self, why: Refused) -> Answer {
        let refusal = &self.listener.refusal;
        let own = refusal.codes.get(why.name());
        let code = own.map_or(why.name(), String::as_str);
        let own = refusal.messages.get(why.name());
        let message = own.map_or(why.message(), String::as_str);
        let shape = refusal.body.as_deref().unwrap_or("{message}");
        let is_json = serde_json::from_str::<serde_json::Value>(&filled(shape, "x", "x")).is_ok();
        let body = match is_json {
            true => filled(shape, &escaped(code), &escaped(message)),
            false => filled(shape, code, message),
        };
        let kind = refusal.content_type.as_deref().unwrap_or(match is_json {
            true => "application/json",
            false => "text/plain; charset=utf-8",
        });
        let mut answer = Response::new(Full::new(body.into()));
        *answer.status_mut() = why.status();
        let headers = answer.headers_mut();
        if let Ok(kind) = HeaderValue::from_str(kind) {
            headers.insert(header::CONTENT_TYPE, kind);
        }
        if why == Refused::Unauthorized {
            headers.insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        }
        answer
    }
}

/// `{code}` and `{message}` in one pass, so that neither can bring the other.
fn filled(shape: &str, code: &str, message: &str) -> String {
    let mut body = String::with_capacity(shape.len() + code.len() + message.len());
    let mut rest = shape;
    while let Some(at) = rest.find('{') {
        body.push_str(&rest[..at]);
        rest = &rest[at..];
        if let Some(after) = rest.strip_prefix("{code}") {
            body.push_str(code);
            rest = after;
        } else if let Some(after) = rest.strip_prefix("{message}") {
            body.push_str(message);
            rest = after;
        } else {
            body.push('{');
            rest = &rest[1..];
        }
    }
    body.push_str(rest);
    body
}

/// As it is written inside a JSON string.
fn escaped(text: &str) -> String {
    let text = json!(text).to_string();
    text[1..text.len() - 1].to_owned()
}

/// Whether a browser says that a page of another site asks, be it with a plain
/// link or picture, which carry no `Origin`.
fn is_of_a_page(parts: &Parts) -> bool {
    let site = parts.headers.get("sec-fetch-site");
    site.is_some_and(|site| site != "same-origin" && site != "none")
}

/// What a page of a listed site is told before it asks.
fn allowed(page: &HeaderValue) -> Answer {
    let mut answer = Response::new(Full::default());
    *answer.status_mut() = StatusCode::NO_CONTENT;
    let headers = answer.headers_mut();
    headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, page.clone());
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET, HEAD, POST, PUT, PATCH, DELETE"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static("authorization, content-type, *"),
    );
    headers.insert(header::VARY, HeaderValue::from_static("Origin"));
    answer
}

/// What the plugin reads of the headers: not the token.
fn headers(parts: &Parts) -> Vec<(String, String)> {
    let known = parts.headers.iter();
    known
        .filter(|(name, _)| *name != header::AUTHORIZATION)
        .map(|(name, value)| {
            let value = String::from_utf8_lossy(value.as_bytes()).into_owned();
            (name.as_str().to_owned(), value)
        })
        .collect()
}

/// The plugin's answer, or none when it is no HTTP.
fn response(answer: HttpResponse, public: bool) -> Option<Answer> {
    let status = StatusCode::from_u16(answer.status).ok()?;
    if status.is_informational() {
        return None;
    }
    let mut response = Response::new(Full::new(answer.body.into()));
    *response.status_mut() = status;
    for (name, value) in answer.headers {
        let name = HeaderName::try_from(name).ok()?;
        let value = HeaderValue::try_from(value).ok()?;
        // The host's to say: how the body travels, and which pages may read it.
        let theirs = [
            header::CONNECTION,
            header::CONTENT_LENGTH,
            header::TRANSFER_ENCODING,
            header::UPGRADE,
        ];
        if theirs.contains(&name) || !public && name.as_str().starts_with("access-control-") {
            continue;
        }
        response.headers_mut().append(name, value);
    }
    Some(response)
}

/// The token of an `Authorization: Bearer <token>` header.
fn bearer(value: &str) -> Option<&str> {
    let (scheme, token) = value.trim().split_once(' ')?;
    scheme.eq_ignore_ascii_case("bearer").then(|| token.trim())
}

/// Compares in time that depends only on the lengths.
fn same(one: &[u8], other: &[u8]) -> bool {
    let differs = one.iter().zip(other).fold(0, |all, (a, b)| all | (a ^ b));
    one.len() == other.len() && std::hint::black_box(differs) == 0
}

/// A listener that is open. Dropped, its address is free again.
pub(super) struct Listening {
    stop: Option<oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Listening {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Listens on a thread of its own. None when it could not start.
pub(super) fn open(sockets: Vec<std::net::TcpListener>, gate: Arc<Gate>) -> Option<Listening> {
    for socket in &sockets {
        socket.set_nonblocking(true).ok()?;
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()?;
    let (stop, stopped) = oneshot::channel::<()>();
    let thread = std::thread::Builder::new()
        .name("parlo-plugin-door".into())
        .spawn(move || {
            // With the runtime go its connections, and with each what it asks.
            runtime.block_on(async {
                let seats = Arc::<Seats>::default();
                for socket in sockets {
                    tokio::spawn(listen(socket, Arc::clone(&gate), Arc::clone(&seats)));
                }
                let _ = stopped.await;
            });
        })
        .ok()?;
    Some(Listening {
        stop: Some(stop),
        thread: Some(thread),
    })
}

async fn listen(socket: std::net::TcpListener, gate: Arc<Gate>, seats: Arc<Seats>) {
    let Ok(listener) = tokio::net::TcpListener::from_std(socket) else {
        return;
    };
    loop {
        let Ok((stream, from)) = listener.accept().await else {
            // Out of file descriptors, say: wait instead of spinning.
            tokio::time::sleep(Duration::from_millis(100)).await;
            continue;
        };
        let near = from.ip().to_canonical().is_loopback();
        let Some(seat) = seats.seat(near).await else {
            continue;
        };
        let gate = Arc::clone(&gate);
        tokio::spawn(async move {
            let let_in = seat.let_in.clone();
            let stream = Taking {
                stream,
                stalled: None,
            };
            let service = hyper::service::service_fn(move |mut request: Request<_>| {
                request.extensions_mut().insert(let_in.clone());
                let gate = Arc::clone(&gate);
                async move { Ok::<_, Infallible>(gate.answer(request).await) }
            });
            // A client that leaves ends the connection, which drops the answer.
            let served = hyper::server::conn::http1::Builder::new()
                .timer(hyper_util::rt::TokioTimer::new())
                .header_read_timeout(HEADERS)
                .max_buf_size(AHEAD)
                .serve_connection(hyper_util::rt::TokioIo::new(stream), service);
            tokio::select! {
                () = seat.end.notified() => {}
                _ = served => {}
            }
        });
    }
}

/// A connection whose client has to take what is written to it: after
/// [`STALLED`] without that, it ends.
struct Taking {
    stream: tokio::net::TcpStream,
    /// Since something waits to be taken.
    stalled: Option<Pin<Box<tokio::time::Sleep>>>,
}

impl Taking {
    fn progress<T>(
        &mut self,
        cx: &mut Context<'_>,
        done: Poll<io::Result<T>>,
    ) -> Poll<io::Result<T>> {
        if done.is_ready() {
            self.stalled = None;
            return done;
        }
        let stalled = self
            .stalled
            .get_or_insert_with(|| Box::pin(tokio::time::sleep(STALLED)));
        stalled
            .as_mut()
            .poll(cx)
            .map(|()| Err(io::ErrorKind::TimedOut.into()))
    }
}

impl AsyncRead for Taking {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        to: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_read(cx, to)
    }
}

impl AsyncWrite for Taking {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let done = Pin::new(&mut self.stream).poll_write(cx, bytes);
        self.progress(cx, done)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        pieces: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let done = Pin::new(&mut self.stream).poll_write_vectored(cx, pieces);
        self.progress(cx, done)
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}
