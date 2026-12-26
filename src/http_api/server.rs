//! The routes. Each request that touches an account goes to its worker as a
//! [`Request`] and waits for the answer.

use std::convert::Infallible;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use http_body_util::{BodyExt, Full, Limited};
use hyper::body::{Body, Bytes};
use hyper::{Method, Request as HttpRequest, Response, StatusCode, header};
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc::UnboundedSender, oneshot};

use super::{
    Accounts, Job, Kind, NewMessage, NotCancelled, QueueInfo, Refused, Request, Upload, multipart,
};
use crate::backend::Command;

/// Largest request body: a video or a long voice message, with room.
const BODY_LIMIT: usize = 100 * 1024 * 1024;
/// Longest text or caption, in bytes.
const TEXT_LIMIT: usize = 65_536;
const KEY_LIMIT: usize = 200;
/// How long a worker may take to answer; it may be busy with the archive.
const WORKER_TIMEOUT: Duration = Duration::from_secs(15);
/// Bodies read at once, so a burst of uploads cannot take all the memory.
pub(super) const UPLOADS_AT_ONCE: usize = 4;
const SWAGGER: &str = include_str!("swagger.json");

pub(super) struct Shared {
    pub accounts: Accounts,
    pub token: Arc<RwLock<Option<String>>>,
    pub limit: Arc<AtomicUsize>,
    pub uploads: tokio::sync::Semaphore,
}

type Answer = Response<Full<Bytes>>;

/// Serves until `stop` resolves or its sender is dropped.
pub(super) async fn serve(
    listener: std::net::TcpListener,
    shared: Arc<Shared>,
    mut stop: oneshot::Receiver<()>,
) {
    let listener = match tokio::net::TcpListener::from_std(listener) {
        Ok(listener) => listener,
        Err(error) => {
            log::warn!("the HTTP API could not listen: {error}");
            return;
        }
    };
    loop {
        tokio::select! {
            _ = &mut stop => break,
            accepted = listener.accept() => {
                let Ok((stream, _)) = accepted else {
                    // Out of file descriptors, say: wait instead of spinning.
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                };
                let shared = Arc::clone(&shared);
                tokio::spawn(async move {
                    let service = hyper::service::service_fn(move |request| {
                        let shared = Arc::clone(&shared);
                        async move { Ok::<_, Infallible>(handle(request, &shared).await) }
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(hyper_util::rt::TokioIo::new(stream), service)
                        .await;
                });
            }
        }
    }
}

pub(super) async fn handle<B>(request: HttpRequest<B>, shared: &Shared) -> Answer
where
    B: Body<Data = Bytes>,
    B::Error: std::error::Error + Send + Sync + 'static,
{
    let path = request.uri().path().to_owned();
    let query = request.uri().query().unwrap_or_default().to_owned();
    let method = request.method().clone();
    let segments: Vec<&str> = path.trim_matches('/').split('/').collect();
    match (&method, segments.as_slice()) {
        (&Method::GET, ["swagger.json"]) => {
            let mut answer = Response::new(Full::new(Bytes::from_static(SWAGGER.as_bytes())));
            let headers = answer.headers_mut();
            headers.insert(
                header::CONTENT_TYPE,
                header::HeaderValue::from_static("application/json"),
            );
            // So a Swagger UI on another origin can read it. It holds no data.
            headers.insert(
                header::ACCESS_CONTROL_ALLOW_ORIGIN,
                header::HeaderValue::from_static("*"),
            );
            return answer;
        }
        (&Method::GET, ["v1", "health"]) => {
            return json(
                StatusCode::OK,
                &serde_json::json!({"status": "ok", "version": env!("CARGO_PKG_VERSION")}),
            );
        }
        _ => {}
    }
    if !authorized(&request, shared) {
        let mut answer = error(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "Send the token as `Authorization: Bearer <token>`.",
        );
        answer.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            header::HeaderValue::from_static("Bearer"),
        );
        return answer;
    }
    let account = parameter(&query, "account");
    match (&method, segments.as_slice()) {
        (&Method::POST, ["v1", "messages"]) => post_message(request, shared).await,
        (&Method::GET, ["v1", "messages", id]) => status(shared, account.as_deref(), id).await,
        (&Method::DELETE, ["v1", "messages", id]) => cancel(shared, account.as_deref(), id).await,
        (&Method::GET, ["v1", "queue"]) => queue(shared, account.as_deref()).await,
        (_, ["v1", "messages"] | ["v1", "messages", _] | ["v1", "queue"]) => error(
            StatusCode::METHOD_NOT_ALLOWED,
            "method_not_allowed",
            "This route does not take that method.",
        ),
        _ => error(
            StatusCode::NOT_FOUND,
            "not_found",
            "No such route. See /swagger.json.",
        ),
    }
}

fn authorized<B>(request: &HttpRequest<B>, shared: &Shared) -> bool {
    let token = shared.token.read().unwrap_or_else(PoisonError::into_inner);
    let Some(token) = token.as_deref() else {
        return false;
    };
    let Some(sent) = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
    else {
        return false;
    };
    // Constant time, so the answer's timing does not tell how much matched.
    sent.len() == token.len()
        && sent
            .bytes()
            .zip(token.bytes())
            .fold(0, |difference, (a, b)| difference | (a ^ b))
            == 0
}

/// The body of a JSON `POST /v1/messages`, which only sends text.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Posted {
    account: Option<String>,
    to: String,
    #[serde(rename = "type", default = "text_kind")]
    kind: Kind,
    text: Option<String>,
    caption: Option<String>,
    idempotency_key: Option<String>,
}

fn text_kind() -> Kind {
    Kind::Text
}

/// What a client sent, before it is checked.
#[derive(Default)]
struct Form {
    account: Option<String>,
    to: Option<String>,
    kind: Option<String>,
    text: Option<String>,
    caption: Option<String>,
    idempotency_key: Option<String>,
    file: Option<Upload>,
}

async fn post_message<B>(request: HttpRequest<B>, shared: &Shared) -> Answer
where
    B: Body<Data = Bytes>,
    B::Error: std::error::Error + Send + Sync + 'static,
{
    let content_type = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    // Waits its turn rather than failing: the semaphore is never closed.
    let Ok(_reading) = shared.uploads.acquire().await else {
        return unavailable();
    };
    let body = match Limited::new(request.into_body(), BODY_LIMIT)
        .collect()
        .await
    {
        Ok(body) => body.to_bytes(),
        Err(_) => {
            return error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "too_large",
                format!(
                    "The body is unreadable or over {} MiB.",
                    BODY_LIMIT / 1024 / 1024
                ),
            );
        }
    };
    let form = if let Some(boundary) = multipart::boundary(&content_type) {
        match read_form(&body, &boundary) {
            Ok(form) => form,
            Err(message) => return invalid(message),
        }
    } else if content_type
        .split(';')
        .next()
        .is_some_and(|kind| kind.trim().eq_ignore_ascii_case("application/json"))
    {
        match serde_json::from_slice::<Posted>(&body) {
            Ok(posted) => Form {
                account: posted.account,
                to: Some(posted.to),
                kind: Some(posted.kind.as_str().to_owned()),
                text: posted.text,
                caption: posted.caption,
                idempotency_key: posted.idempotency_key,
                file: None,
            },
            Err(problem) => return invalid(format!("The JSON body is invalid: {problem}")),
        }
    } else {
        return error(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "unsupported_media_type",
            "Send application/json for text, multipart/form-data for files.",
        );
    };
    let (account, message) = match check(form) {
        Ok(checked) => checked,
        Err(message) => return invalid(message),
    };
    let (id, commands) = match pick(shared, account.as_deref()) {
        Ok(picked) => picked,
        Err(answer) => return *answer,
    };
    let limit = shared.limit.load(Ordering::Relaxed);
    let answer = ask(&commands, |reply| Request::Enqueue {
        message,
        limit,
        reply,
    })
    .await;
    match answer {
        None => unavailable(),
        Some(Ok(job)) => {
            let mut answer = json(
                StatusCode::ACCEPTED,
                &Shown {
                    account: &id,
                    job: &job,
                },
            );
            if let Ok(location) = header::HeaderValue::from_str(&format!("/v1/messages/{}", job.id))
            {
                answer.headers_mut().insert(header::LOCATION, location);
            }
            answer
        }
        Some(Err(Refused::Invalid(message))) => invalid(message),
        Some(Err(Refused::QueueFull)) => error(
            StatusCode::TOO_MANY_REQUESTS,
            "queue_full",
            format!("This account already has {limit} messages waiting."),
        ),
        Some(Err(Refused::UploadsFull)) => error(
            StatusCode::TOO_MANY_REQUESTS,
            "uploads_full",
            format!(
                "This account's files waiting to send already take {} MiB.",
                crate::http_api::UPLOAD_BUDGET / 1024 / 1024
            ),
        ),
        Some(Err(Refused::Storage)) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage",
            "The message could not be stored.",
        ),
    }
}

fn read_form(body: &[u8], boundary: &str) -> Result<Form, String> {
    let mut form = Form::default();
    for part in multipart::parse(body, boundary)? {
        if part.name == "file" {
            if form.file.is_some() {
                return Err("Send one file per message.".into());
            }
            let name = part.file_name.unwrap_or_else(|| "file".to_owned());
            // A specific type from the client wins over the file's name.
            let mime = part
                .content_type
                .map(|mime| {
                    mime.split(';')
                        .next()
                        .unwrap_or_default()
                        .trim()
                        .to_ascii_lowercase()
                })
                .filter(|mime| !mime.is_empty() && mime != "application/octet-stream")
                .unwrap_or_else(|| {
                    mime_guess2::from_path(&name)
                        .first_or_octet_stream()
                        .to_string()
                });
            form.file = Some(Upload {
                name,
                mime,
                bytes: part.data,
            });
            continue;
        }
        let slot = match part.name.as_str() {
            "account" => &mut form.account,
            "to" => &mut form.to,
            "type" => &mut form.kind,
            "text" => &mut form.text,
            "caption" => &mut form.caption,
            "idempotency_key" => &mut form.idempotency_key,
            other => return Err(format!("Unknown field `{other}`.")),
        };
        let value =
            String::from_utf8(part.data).map_err(|_| format!("`{}` is not UTF-8.", part.name))?;
        *slot = Some(value);
    }
    Ok(form)
}

/// Checks a request's shape. The worker checks the destination and file type.
fn check(form: Form) -> Result<(Option<String>, NewMessage), String> {
    let to = form
        .to
        .map(|to| to.trim().to_owned())
        .filter(|to| !to.is_empty())
        .ok_or("`to` is required.")?;
    let kind = match form.kind.as_deref().map(str::trim) {
        None | Some("") => Kind::Text,
        Some(kind) => Kind::parse(kind).ok_or_else(|| {
            format!("`type` must be text, image, video, audio or voice, not `{kind}`.")
        })?,
    };
    let blank = |text: &Option<String>| text.as_deref().is_none_or(|text| text.trim().is_empty());
    let text = match kind {
        Kind::Text => {
            if form.file.is_some() || form.caption.is_some() {
                return Err("A text message takes `text`, without a file or caption.".into());
            }
            if blank(&form.text) {
                return Err("`text` is required.".into());
            }
            form.text
        }
        Kind::Image | Kind::Video => {
            if form.text.is_some() {
                return Err("Photos and videos take `caption`, not `text`.".into());
            }
            form.caption.filter(|caption| !caption.trim().is_empty())
        }
        Kind::Audio | Kind::Voice => {
            if form.text.is_some() || form.caption.is_some() {
                return Err("Audio takes no text or caption.".into());
            }
            None
        }
    };
    if text.as_ref().is_some_and(|text| text.len() > TEXT_LIMIT) {
        return Err(format!("The text is over {TEXT_LIMIT} bytes."));
    }
    if kind != Kind::Text && form.file.as_ref().is_none_or(|file| file.bytes.is_empty()) {
        return Err(format!(
            "A {} message needs a non-empty `file`.",
            kind.as_str()
        ));
    }
    let idempotency_key = form.idempotency_key.filter(|key| !key.is_empty());
    if idempotency_key
        .as_ref()
        .is_some_and(|key| key.len() > KEY_LIMIT)
    {
        return Err(format!("`idempotency_key` is over {KEY_LIMIT} bytes."));
    }
    Ok((
        form.account.filter(|account| !account.is_empty()),
        NewMessage {
            to,
            kind,
            text,
            file: form.file,
            idempotency_key,
        },
    ))
}

async fn status(shared: &Shared, account: Option<&str>, id: &str) -> Answer {
    for (account, commands) in candidates(shared, account) {
        match ask(&commands, |reply| Request::Status {
            id: id.to_owned(),
            reply,
        })
        .await
        {
            Some(Ok(Some(job))) => {
                return json(
                    StatusCode::OK,
                    &Shown {
                        account: &account,
                        job: &job,
                    },
                );
            }
            Some(Ok(None)) => {}
            Some(Err(_)) => return storage_failed(),
            None => return unavailable(),
        }
    }
    missing()
}

async fn cancel(shared: &Shared, account: Option<&str>, id: &str) -> Answer {
    for (account, commands) in candidates(shared, account) {
        match ask(&commands, |reply| Request::Cancel {
            id: id.to_owned(),
            reply,
        })
        .await
        {
            Some(Ok(job)) => {
                return json(
                    StatusCode::OK,
                    &Shown {
                        account: &account,
                        job: &job,
                    },
                );
            }
            Some(Err(NotCancelled::TooLate(job))) => {
                return json(
                    StatusCode::CONFLICT,
                    &Shown {
                        account: &account,
                        job: &job,
                    },
                );
            }
            Some(Err(NotCancelled::NotFound)) => {}
            Some(Err(NotCancelled::Storage)) => return storage_failed(),
            None => return unavailable(),
        }
    }
    missing()
}

async fn queue(shared: &Shared, account: Option<&str>) -> Answer {
    #[derive(Serialize)]
    struct Shown {
        account: String,
        #[serde(flatten)]
        queue: QueueInfo,
    }
    let wanted = account.is_some();
    let mut accounts = Vec::new();
    for (account, commands) in candidates(shared, account) {
        match ask(&commands, |reply| Request::Queue { reply }).await {
            Some(Ok(queue)) => accounts.push(Shown { account, queue }),
            Some(Err(_)) => return storage_failed(),
            None => return unavailable(),
        }
    }
    if wanted && accounts.is_empty() {
        return error(
            StatusCode::NOT_FOUND,
            "unknown_account",
            "No linked account has that id.",
        );
    }
    json(
        StatusCode::OK,
        &serde_json::json!({"limit": shared.limit.load(Ordering::Relaxed), "accounts": accounts}),
    )
}

/// A job with the account it belongs to.
#[derive(Serialize)]
struct Shown<'a> {
    account: &'a str,
    #[serde(flatten)]
    job: &'a Job,
}

fn accounts(shared: &Shared) -> Vec<(String, UnboundedSender<Command>)> {
    shared
        .accounts
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

/// The named account, or the only one; else the answer that says why not.
fn pick(
    shared: &Shared,
    account: Option<&str>,
) -> Result<(String, UnboundedSender<Command>), Box<Answer>> {
    let accounts = accounts(shared);
    match account {
        Some(wanted) => accounts
            .into_iter()
            .find(|(id, _)| id == wanted)
            .ok_or_else(|| {
                Box::new(error(
                    StatusCode::NOT_FOUND,
                    "unknown_account",
                    "No linked account has that id.",
                ))
            }),
        None if accounts.len() == 1 => Ok(accounts.into_iter().next().expect("one account")),
        None => Err(Box::new(invalid(format!(
            "Several accounts are linked: name one in `account` ({}).",
            accounts
                .iter()
                .map(|(id, _)| id.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )))),
    }
}

/// The named account, or all of them.
fn candidates(shared: &Shared, account: Option<&str>) -> Vec<(String, UnboundedSender<Command>)> {
    let mut accounts = accounts(shared);
    if let Some(wanted) = account {
        accounts.retain(|(id, _)| id == wanted);
    }
    accounts
}

async fn ask<T>(
    commands: &UnboundedSender<Command>,
    request: impl FnOnce(oneshot::Sender<T>) -> Request,
) -> Option<T> {
    let (reply, answer) = oneshot::channel();
    commands.send(Command::HttpApi(request(reply))).ok()?;
    tokio::time::timeout(WORKER_TIMEOUT, answer)
        .await
        .ok()?
        .ok()
}

/// A query parameter, as sent: account ids need no decoding.
fn parameter(query: &str, key: &str) -> Option<String> {
    query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(name, _)| *name == key)
        .map(|(_, value)| value.to_owned())
        .filter(|value| !value.is_empty())
}

fn json(status: StatusCode, value: &impl Serialize) -> Answer {
    let body = serde_json::to_vec(value).unwrap_or_default();
    let mut answer = Response::new(Full::new(Bytes::from(body)));
    *answer.status_mut() = status;
    answer.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/json"),
    );
    answer
}

fn error(status: StatusCode, code: &str, message: impl Into<String>) -> Answer {
    json(
        status,
        &serde_json::json!({"error": {"code": code, "message": message.into()}}),
    )
}

fn invalid(message: impl Into<String>) -> Answer {
    error(StatusCode::BAD_REQUEST, "invalid_request", message)
}

fn missing() -> Answer {
    error(
        StatusCode::NOT_FOUND,
        "not_found",
        "No message has that id.",
    )
}

fn storage_failed() -> Answer {
    error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "storage",
        "The account's archive could not be read.",
    )
}

fn unavailable() -> Answer {
    error(
        StatusCode::SERVICE_UNAVAILABLE,
        "account_unavailable",
        "The account did not answer. Try again.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http_api::State;
    use tokio::sync::mpsc;

    const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn shared(ids: &[&str]) -> (Shared, Vec<mpsc::UnboundedReceiver<Command>>) {
        let mut accounts = Vec::new();
        let mut inboxes = Vec::new();
        for id in ids {
            let (commands, inbox) = mpsc::unbounded_channel();
            accounts.push(((*id).to_owned(), commands));
            inboxes.push(inbox);
        }
        let shared = Shared {
            accounts: Arc::new(RwLock::new(accounts)),
            token: Arc::new(RwLock::new(Some(TOKEN.to_owned()))),
            limit: Arc::new(AtomicUsize::new(3)),
            uploads: tokio::sync::Semaphore::new(UPLOADS_AT_ONCE),
        };
        (shared, inboxes)
    }

    fn request(
        method: Method,
        uri: &str,
        content_type: &str,
        body: &[u8],
    ) -> HttpRequest<Full<Bytes>> {
        HttpRequest::builder()
            .method(method)
            .uri(uri)
            .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
            .header(header::CONTENT_TYPE, content_type)
            .body(Full::new(Bytes::copy_from_slice(body)))
            .unwrap()
    }

    async fn body(answer: Answer) -> serde_json::Value {
        let bytes = answer.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap()
    }

    fn job(id: &str) -> Job {
        Job {
            id: id.into(),
            to: "5511999990000@s.whatsapp.net".into(),
            kind: Kind::Text,
            state: State::Queued,
            attempts: 0,
            message_id: None,
            error: None,
            failure: None,
            created_at: 1,
            updated_at: 1,
            retry_at: None,
            pacing: None,
        }
    }

    #[tokio::test]
    async fn only_the_docs_and_health_need_no_token() {
        let (shared, _inboxes) = shared(&["1"]);
        let open = |uri: &str| {
            HttpRequest::builder()
                .uri(uri)
                .body(Full::new(Bytes::new()))
                .unwrap()
        };
        let swagger = handle(open("/swagger.json"), &shared).await;
        assert_eq!(swagger.status(), StatusCode::OK);
        let document = body(swagger).await;
        assert_eq!(document["openapi"], "3.0.3");
        assert_eq!(
            handle(open("/v1/health"), &shared).await.status(),
            StatusCode::OK
        );
        for uri in ["/v1/queue", "/v1/messages/abc"] {
            let answer = handle(open(uri), &shared).await;
            assert_eq!(answer.status(), StatusCode::UNAUTHORIZED, "{uri}");
        }
        let wrong = HttpRequest::builder()
            .uri("/v1/queue")
            .header(header::AUTHORIZATION, format!("Bearer {}", &TOKEN[1..]))
            .body(Full::new(Bytes::new()))
            .unwrap();
        assert_eq!(
            handle(wrong, &shared).await.status(),
            StatusCode::UNAUTHORIZED
        );
    }

    #[tokio::test]
    async fn a_posted_text_reaches_the_worker_and_answers_202() {
        let (shared, mut inboxes) = shared(&["1"]);
        let worker = tokio::spawn(async move {
            let Some(Command::HttpApi(Request::Enqueue {
                message,
                limit,
                reply,
            })) = inboxes[0].recv().await
            else {
                panic!("expected an enqueue");
            };
            assert_eq!(limit, 3);
            assert_eq!(message.to, "+5511999990000");
            assert_eq!(message.kind, Kind::Text);
            assert_eq!(message.text.as_deref(), Some("hello"));
            assert_eq!(message.idempotency_key.as_deref(), Some("k1"));
            reply.send(Ok(job("j1"))).unwrap();
        });
        let answer = handle(
            request(
                Method::POST,
                "/v1/messages",
                "application/json",
                br#"{"to":" +5511999990000 ","text":"hello","idempotency_key":"k1"}"#,
            ),
            &shared,
        )
        .await;
        worker.await.unwrap();
        assert_eq!(answer.status(), StatusCode::ACCEPTED);
        assert_eq!(answer.headers()[header::LOCATION], "/v1/messages/j1");
        let shown = body(answer).await;
        assert_eq!(shown["account"], "1");
        assert_eq!(shown["id"], "j1");
        assert_eq!(shown["state"], "queued");
        assert_eq!(shown["type"], "text");
    }

    #[tokio::test]
    async fn a_multipart_photo_carries_its_caption_and_type() {
        let (shared, mut inboxes) = shared(&["1", "2"]);
        let form = b"--b\r\nContent-Disposition: form-data; name=\"account\"\r\n\r\n2\r\n\
            --b\r\nContent-Disposition: form-data; name=\"to\"\r\n\r\n123@g.us\r\n\
            --b\r\nContent-Disposition: form-data; name=\"type\"\r\n\r\nimage\r\n\
            --b\r\nContent-Disposition: form-data; name=\"caption\"\r\n\r\nlook\r\n\
            --b\r\nContent-Disposition: form-data; name=\"file\"; filename=\"p.png\"\r\n\
            Content-Type: application/octet-stream\r\n\r\n\x89PNG\r\n--b--\r\n";
        let worker = tokio::spawn(async move {
            let Some(Command::HttpApi(Request::Enqueue { message, reply, .. })) =
                inboxes[1].recv().await
            else {
                panic!("expected an enqueue on the second account");
            };
            assert!(inboxes[0].try_recv().is_err());
            assert_eq!(message.kind, Kind::Image);
            assert_eq!(message.text.as_deref(), Some("look"));
            let file = message.file.unwrap();
            assert_eq!(file.name, "p.png");
            assert_eq!(file.mime, "image/png", "guessed from the name");
            assert_eq!(file.bytes, b"\x89PNG");
            reply.send(Err(Refused::QueueFull)).unwrap();
        });
        let answer = handle(
            request(
                Method::POST,
                "/v1/messages",
                "multipart/form-data; boundary=b",
                form,
            ),
            &shared,
        )
        .await;
        worker.await.unwrap();
        assert_eq!(answer.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(body(answer).await["error"]["code"], "queue_full");
    }

    #[tokio::test]
    async fn malformed_posts_never_reach_a_worker() {
        let (shared, mut inboxes) = shared(&["1", "2"]);
        let cases: [(&str, &[u8]); 6] = [
            ("application/json", br#"{"to":"1","text":"x"}"#),
            ("application/json", br#"{"account":"1","to":"","text":"x"}"#),
            (
                "application/json",
                br#"{"account":"1","to":"1","text":"  "}"#,
            ),
            (
                "application/json",
                br#"{"account":"1","to":"1","type":"image","caption":"x"}"#,
            ),
            (
                "application/json",
                br#"{"account":"1","to":"1","text":"x","extra":1}"#,
            ),
            ("text/plain", b"hello"),
        ];
        for (content_type, payload) in cases {
            let answer = handle(
                request(Method::POST, "/v1/messages", content_type, payload),
                &shared,
            )
            .await;
            assert!(
                answer.status().is_client_error(),
                "{}",
                String::from_utf8_lossy(payload)
            );
        }
        assert!(inboxes.iter_mut().all(|inbox| inbox.try_recv().is_err()));
    }

    #[tokio::test]
    async fn status_and_cancel_look_through_every_account() {
        let (shared, mut inboxes) = shared(&["1", "2"]);
        let mut second = inboxes.pop().unwrap();
        let mut first = inboxes.pop().unwrap();
        let workers = tokio::spawn(async move {
            let Some(Command::HttpApi(Request::Status { reply, .. })) = first.recv().await else {
                panic!()
            };
            reply.send(Ok(None)).unwrap();
            let Some(Command::HttpApi(Request::Status { id, reply })) = second.recv().await else {
                panic!()
            };
            reply.send(Ok(Some(job(&id)))).unwrap();
            let Some(Command::HttpApi(Request::Cancel { reply, .. })) = first.recv().await else {
                panic!()
            };
            reply.send(Err(NotCancelled::NotFound)).unwrap();
            let Some(Command::HttpApi(Request::Cancel { id, reply })) = second.recv().await else {
                panic!()
            };
            let mut sending = job(&id);
            sending.state = State::Sending;
            reply
                .send(Err(NotCancelled::TooLate(Box::new(sending))))
                .unwrap();
        });
        let found = handle(request(Method::GET, "/v1/messages/j9", "", b""), &shared).await;
        assert_eq!(found.status(), StatusCode::OK);
        assert_eq!(body(found).await["account"], "2");
        let late = handle(request(Method::DELETE, "/v1/messages/j9", "", b""), &shared).await;
        assert_eq!(late.status(), StatusCode::CONFLICT);
        assert_eq!(body(late).await["state"], "sending");
        workers.await.unwrap();
    }
}
