//! MCP over Streamable HTTP: one path, which takes requests by `POST` and ends
//! a session by `DELETE`. The token, `Host` and `Origin` were the host's to
//! check.
//!
//! An answer has the form of an event stream, which every client must take, but
//! is whole when it leaves: the host streams no response, and the server never
//! has anything to say by itself. So there is no stream to `GET`, and nothing
//! to resume.

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use parlo_plugin_types::{HttpRequest, HttpResponse};
use serde_json::Value;

use crate::host::HostCall;
use crate::permissions::Door;
use crate::plugin::Core;
use crate::protocol::{
    Settled, VERSIONS, WITHOUT_HANDSHAKE, incomplete, is_discovery, negotiated, opening,
};
use crate::rpc::{
    self, Failure, HEADER_MISMATCH, INVALID_PARAMS, INVALID_REQUEST, Id, METHOD_NOT_FOUND, Message,
    Outcome, PARSE_ERROR, Request, UNSUPPORTED_VERSION,
};
use crate::tasks::{Cancel, Underway};
use crate::tools::Caller;

const PATH: &str = "/mcp";
const JSON: &str = "application/json";
const EVENTS: &str = "text/event-stream";
const VERSION: &str = "mcp-protocol-version";
const SESSION: &str = "mcp-session-id";
const METHOD: &str = "mcp-method";
const NAME: &str = "mcp-name";

/// How long a session that nobody uses lasts.
const IDLE_MS: i64 = 5 * 60 * 1000;

/// A client that opened with `initialize`. It lasts as long as the instance at
/// most; a client whose session is gone gets 404 and opens another.
pub(crate) struct Session {
    version: &'static str,
    /// The account on screen when it opened, so that what a client does never
    /// moves to another account because the user looked at one.
    account: Option<String>,
    used_at: i64,
    running: Underway,
}

impl Session {
    fn end(self) {
        self.running.cancel_all();
    }
}

/// A response that ends the matter before the request reaches the server.
type Checked<T = ()> = Result<T, HttpResponse>;

fn plain(status: u16, text: impl Into<String>) -> HttpResponse {
    HttpResponse {
        status,
        headers: vec![header("content-type", "text/plain; charset=utf-8")],
        body: text.into(),
    }
}

fn header(name: &str, value: &str) -> (String, String) {
    (name.to_owned(), value.to_owned())
}

fn json(status: u16, message: &Value) -> HttpResponse {
    HttpResponse {
        status,
        headers: vec![header("content-type", JSON)],
        body: message.to_string(),
    }
}

/// Without a message for a request that was cancelled.
fn events(message: Option<&Value>) -> HttpResponse {
    HttpResponse {
        status: 200,
        headers: vec![
            header("content-type", EVENTS),
            header("cache-control", "no-cache"),
        ],
        body: message.map_or_else(String::new, |message| format!("data: {message}\n\n")),
    }
}

fn accepted() -> HttpResponse {
    HttpResponse {
        status: 202,
        headers: Vec::new(),
        body: String::new(),
    }
}

fn wrong_method(allowed: &str) -> HttpResponse {
    let mut response = plain(405, "Method Not Allowed");
    response.headers.push(header("allow", allowed));
    response
}

fn no_session_named() -> HttpResponse {
    plain(400, "Bad Request: Session ID is required")
}

fn no_such_session() -> HttpResponse {
    plain(404, "Not Found: Session not found")
}

/// The media types the client takes. One with a quality of zero is refused.
fn accepted_types(request: &HttpRequest) -> impl Iterator<Item = &str> {
    let headers = request.headers.iter();
    headers
        .filter(|(name, _)| name == "accept")
        .flat_map(|(_, value)| value.split(','))
        .filter_map(|entry| {
            let mut parts = entry.split(';');
            let kind = parts.next()?.trim();
            let refused = parts.any(|parameter| {
                parameter.split_once('=').is_some_and(|(name, value)| {
                    name.trim().eq_ignore_ascii_case("q") && value.trim().parse::<f32>() == Ok(0.0)
                })
            });
            (!refused).then_some(kind)
        })
}

fn takes(request: &HttpRequest, kind: &str) -> bool {
    accepted_types(request).any(|taken| taken.eq_ignore_ascii_case(kind))
}

fn mismatch(id: Option<&Id>, reason: impl Into<String>) -> HttpResponse {
    json(400, &Failure::new(HEADER_MISMATCH, reason).message(id))
}

/// The version the header names must be known, unless the request names one too
/// and so says itself whether it can be served.
fn check_version(request: &HttpRequest, message: Option<&Message>) -> Checked {
    let named = matches!(message, Some(Message::Request(asked)) if asked.version().is_some());
    match request.header(VERSION) {
        Some(version) if !named && !VERSIONS.contains(&version) => Err(plain(
            400,
            format!("Bad Request: Unsupported MCP-Protocol-Version: {version}"),
        )),
        _ => Ok(()),
    }
}

/// Header and body must name the same version.
fn check_body(request: &HttpRequest, asked: &Request) -> Checked {
    let in_header = request.header(VERSION);
    if let Some(version) = opening(asked) {
        return match in_header {
            Some(header) if header != version => {
                let failure = Failure::new(
                    INVALID_REQUEST,
                    format!(
                        "Invalid Request: MCP-Protocol-Version header ({header}) does not match \
                         initialize params.protocolVersion ({version})"
                    ),
                );
                Err(json(400, &failure.message(Some(&asked.id))))
            }
            _ => Ok(()),
        };
    }
    match (asked.version(), in_header) {
        (None, header) => {
            let needed =
                is_discovery(asked) || header.is_some_and(|version| version >= WITHOUT_HANDSHAKE);
            match incomplete(asked).filter(|_| needed) {
                Some(failure) => {
                    let failure = Failure::new(
                        INVALID_PARAMS,
                        format!("Invalid params: {}", failure.message),
                    );
                    Err(json(400, &failure.message(Some(&asked.id))))
                }
                None => Ok(()),
            }
        }
        (Some(_), None) => Err(mismatch(
            Some(&asked.id),
            "request _meta protocolVersion requires MCP-Protocol-Version header",
        )),
        (Some(version), Some(header)) if header != version => Err(mismatch(
            Some(&asked.id),
            format!(
                "MCP-Protocol-Version header ({header}) does not match request _meta \
                 protocolVersion ({version})"
            ),
        )),
        _ => Ok(()),
    }
}

/// The only value of a header that may come once.
fn sole<'a>(request: &'a HttpRequest, name: &str, shown: &str) -> Result<Option<&'a str>, String> {
    let mut values = request.headers.iter().filter(|(header, _)| header == name);
    let first = values.next().map(|(_, value)| value.as_str());
    match values.next() {
        Some(_) => Err(format!("duplicate {shown} header")),
        None => Ok(first),
    }
}

/// Since 2026-07-28 the headers repeat the method and the name of the tool, so
/// that what stands in between can route a request without reading it. They
/// must not say anything else than the body.
fn check_headers(request: &HttpRequest, message: &Message) -> Checked {
    let applies = request
        .header(VERSION)
        .is_some_and(|version| version >= WITHOUT_HANDSHAKE);
    let (id, method, params) = match message {
        _ if !applies => return Ok(()),
        Message::Answer => return Ok(()),
        Message::Request(asked) => (Some(&asked.id), &asked.method, &asked.params),
        Message::Notification { method, params } => (None, method, params),
    };
    let opens = matches!(message, Message::Request(asked) if opening(asked).is_some());
    let check = || -> Result<(), String> {
        match sole(request, METHOD, "Mcp-Method")? {
            // The first request may still come without.
            None if opens => return Ok(()),
            None => return Err("missing required Mcp-Method header".to_owned()),
            Some(named) if named != method => {
                return Err(format!(
                    "Mcp-Method header `{named}` does not match body method `{method}`"
                ));
            }
            Some(_) => {}
        }
        let field = match method.as_str() {
            "tools/call" | "prompts/get" => "name",
            "resources/read" | "resources/subscribe" | "resources/unsubscribe" => "uri",
            "tasks/get" | "tasks/update" | "tasks/cancel" => "taskId",
            _ => return Ok(()),
        };
        let Some(expected) = params.get(field).and_then(Value::as_str) else {
            return Ok(());
        };
        let named = sole(request, NAME, "Mcp-Name")?
            .ok_or_else(|| format!("missing required Mcp-Name header for `{method}`"))?;
        let named =
            decoded(named).ok_or_else(|| "Mcp-Name header is not valid Base64".to_owned())?;
        if named != expected {
            return Err(format!(
                "Mcp-Name header `{named}` does not match body value `{expected}`"
            ));
        }
        Ok(())
    };
    check().map_err(|reason| mismatch(id, reason))
}

/// A header value that a header could not carry comes as `=?base64?...?=`.
fn decoded(value: &str) -> Option<String> {
    let wrapped = value
        .strip_prefix("=?base64?")
        .and_then(|value| value.strip_suffix("?="));
    match wrapped {
        Some(wrapped) => String::from_utf8(BASE64_STANDARD.decode(wrapped).ok()?).ok(),
        None => Some(value.to_owned()),
    }
}

/// Whether the request belongs to a session: what opens one, and what names no
/// version without them.
fn in_session(request: &HttpRequest, message: Option<&Message>) -> Checked<bool> {
    check_version(request, message)?;
    let asked = match message {
        Some(Message::Request(asked)) => Some(asked),
        _ => None,
    };
    if let Some(asked) = asked {
        check_body(request, asked)?;
        if opening(asked).is_some() {
            return Ok(true);
        }
        if asked.missing().is_empty() {
            return Ok(false);
        }
    }
    let version = asked
        .and_then(Request::version)
        .or_else(|| request.header(VERSION));
    Ok(version.is_none_or(|version| version < WITHOUT_HANDSHAKE))
}

impl Core {
    /// Answers one request. `cancel` is asked when the client left.
    pub(crate) async fn serve(
        &self,
        delivery: String,
        request: HttpRequest,
        cancel: Cancel,
    ) -> HttpResponse {
        if request.path != PATH {
            return plain(404, "Not found. The MCP endpoint is /mcp.");
        }
        let served = match request.method.as_str() {
            "POST" => self.post(delivery, &request, &cancel).await,
            "DELETE" => self.delete(&request),
            // The specification lets a server do without a stream of its own.
            _ => match in_session(&request, None) {
                Ok(false) => Err(wrong_method("POST")),
                Ok(true) => Err(wrong_method("POST, DELETE")),
                Err(response) => Err(response),
            },
        };
        served.unwrap_or_else(|response| response)
    }

    async fn post(
        &self,
        delivery: String,
        request: &HttpRequest,
        cancel: &Cancel,
    ) -> Checked<HttpResponse> {
        if !takes(request, JSON) || !takes(request, EVENTS) {
            return Err(plain(
                406,
                "Not Acceptable: Client must accept both application/json and text/event-stream",
            ));
        }
        let kind = request.header("content-type").unwrap_or_default();
        let kind = kind.split_once(';').map_or(kind, |(kind, _)| kind);
        if !kind.trim().eq_ignore_ascii_case(JSON) {
            return Err(plain(
                415,
                "Unsupported Media Type: Content-Type must be application/json",
            ));
        }
        let message = self.message(&delivery).await?;
        if in_session(request, Some(&message))? {
            self.post_in_session(delivery, request, message, cancel)
                .await
        } else {
            self.post_alone(delivery, request, message, cancel).await
        }
    }

    async fn message(&self, delivery: &str) -> Checked<Message> {
        let body = self
            .call::<String>(HostCall::Body(delivery.to_owned()))
            .await
            .map_err(|_| {
                let failure = Failure::new(PARSE_ERROR, "Parse error: the body is not a text");
                json(400, &failure.message(None))
            })?;
        let value: Value = serde_json::from_str(&body).map_err(|error| {
            let failure = Failure::new(PARSE_ERROR, format!("Parse error: {error}"));
            json(400, &failure.message(None))
        })?;
        let id = value.get("id").and_then(Id::read);
        rpc::read(value).ok_or_else(|| {
            let failure = Failure::new(
                INVALID_REQUEST,
                "Invalid request: unrecognized JSON-RPC message",
            );
            json(400, &failure.message(id.as_ref()))
        })
    }

    async fn post_in_session(
        &self,
        delivery: String,
        request: &HttpRequest,
        message: Message,
        cancel: &Cancel,
    ) -> Checked<HttpResponse> {
        let Some(id) = request.header(SESSION) else {
            check_headers(request, &message)?;
            return match message {
                Message::Request(asked) if is_discovery(&asked) => {
                    Ok(self.answer_alone(delivery, request, asked, cancel).await)
                }
                Message::Request(asked) if opening(&asked).is_some() => {
                    Ok(self.open(delivery, asked, cancel).await)
                }
                _ => Err(no_session_named()),
            };
        };
        let (version, account) = self.enter(id).ok_or_else(no_such_session)?;
        check_headers(request, &message)?;
        let asked = match message {
            Message::Request(asked) => asked,
            Message::Notification { method, params } => {
                if method == "notifications/cancelled"
                    && let Some(cancelled) = params.get("requestId").and_then(Id::read)
                {
                    self.cancel(id, &cancelled);
                }
                return Ok(accepted());
            }
            Message::Answer => return Ok(accepted()),
        };
        self.running(id, |running| {
            running.begins(asked.id.clone(), cancel.clone());
        });
        let settled = Settled {
            version: Some(version.to_owned()),
            inline: false,
        };
        let caller = Caller::new(Door::Http, account, None, delivery);
        let outcome = self.respond(&asked, &settled, &caller, cancel).await;
        self.running(id, |running| {
            running.ended(cancel);
        });
        Ok(in_events(&asked, &outcome, cancel))
    }

    /// Opens a session. Its id is in a header of the answer.
    async fn open(&self, delivery: String, asked: Request, cancel: &Cancel) -> HttpResponse {
        let version = negotiated(opening(&asked).unwrap_or_default());
        let accounts = self.accounts().await.unwrap_or_default();
        let on_screen = accounts.into_iter().find(|account| account.default);
        let account = on_screen.map(|account| account.account);
        let caller = Caller::new(Door::Http, account.clone(), None, delivery);
        let outcome = self
            .respond(&asked, &Settled::default(), &caller, cancel)
            .await;
        let id = crate::plugin::unguessable();
        let session = Session {
            version,
            account,
            used_at: self.now(),
            running: Underway::default(),
        };
        self.sessions.borrow_mut().insert(id.clone(), session);
        let mut response = in_events(&asked, &outcome, cancel);
        response.headers.push(header(SESSION, &id));
        response
    }

    async fn post_alone(
        &self,
        delivery: String,
        request: &HttpRequest,
        message: Message,
        cancel: &Cancel,
    ) -> Checked<HttpResponse> {
        check_headers(request, &message)?;
        match message {
            Message::Request(asked) => {
                Ok(self.answer_alone(delivery, request, asked, cancel).await)
            }
            Message::Notification { .. } => Ok(accepted()),
            Message::Answer => {
                let failure = Failure::new(
                    INVALID_REQUEST,
                    "stateless server does not accept JSON-RPC responses",
                );
                Err(json(400, &failure.message(None)))
            }
        }
    }

    /// Answers a request that stands by itself. What is wrong with it is also
    /// said by the status.
    async fn answer_alone(
        &self,
        delivery: String,
        request: &HttpRequest,
        asked: Request,
        cancel: &Cancel,
    ) -> HttpResponse {
        let settled = Settled {
            version: request.header(VERSION).map(str::to_owned),
            inline: false,
        };
        let caller = Caller::new(Door::Http, None, None, delivery);
        let outcome = self.respond(&asked, &settled, &caller, cancel).await;
        let status = match &outcome {
            Err(failure) => match failure.code {
                UNSUPPORTED_VERSION | HEADER_MISMATCH => 400,
                INVALID_PARAMS if !asked.missing().is_empty() => 400,
                METHOD_NOT_FOUND => 404,
                _ => 200,
            },
            Ok(_) => 200,
        };
        if status == 200 {
            in_events(&asked, &outcome, cancel)
        } else {
            json(status, &rpc::answer(&asked.id, &outcome))
        }
    }

    fn delete(&self, request: &HttpRequest) -> Checked<HttpResponse> {
        if !in_session(request, None)? {
            return Err(wrong_method("POST"));
        }
        let id = request.header(SESSION).ok_or_else(no_session_named)?;
        let session = self.sessions.borrow_mut().remove(id);
        if let Some(session) = session {
            session.end();
        }
        Ok(accepted())
    }

    /// The version and the account of a session, which was used just now.
    fn enter(&self, id: &str) -> Option<(&'static str, Option<String>)> {
        let now = self.now();
        let mut sessions = self.sessions.borrow_mut();
        sessions.retain(|_, session| {
            !session.running.is_empty() || now.saturating_sub(session.used_at) < IDLE_MS
        });
        let session = sessions.get_mut(id)?;
        session.used_at = now;
        Some((session.version, session.account.clone()))
    }

    fn running(&self, id: &str, change: impl FnOnce(&mut Underway)) {
        let now = self.now();
        if let Some(session) = self.sessions.borrow_mut().get_mut(id) {
            session.used_at = now;
            change(&mut session.running);
        }
    }

    fn cancel(&self, id: &str, asked: &Id) {
        let sessions = self.sessions.borrow();
        if let Some(session) = sessions.get(id) {
            session.running.cancel(asked);
        }
    }
}

/// Nobody waits for the answer to a request that was cancelled.
fn in_events(asked: &Request, outcome: &Outcome, cancel: &Cancel) -> HttpResponse {
    if cancel.asked() {
        return events(None);
    }
    events(Some(&rpc::answer(&asked.id, outcome)))
}
