//! What the API answers.

use parlo_plugin_types::{Error, HttpResponse, code};
use serde::Serialize;
use serde_json::json;

use crate::job::{Job, Shown, Standing};

/// The API's own description, an OpenAPI document.
pub const SWAGGER: &str = include_str!("swagger.json");
/// Bytes of uploaded files an account keeps waiting to send at once.
pub(crate) const UPLOAD_BUDGET: u64 = 1024 * 1024 * 1024;

/// Why a request is refused. The host refuses others before: without the token
/// or over the size, says the manifest.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Refused {
    Invalid(String),
    UnknownAccount,
    NoMessage,
    NoRoute,
    Method,
    ContentType,
    QueueFull(usize),
    /// The files waiting to send already take [`UPLOAD_BUDGET`].
    UploadsFull,
    NotStored,
    /// The account's records failed, so the answer is unknown.
    Storage,
    Unavailable,
}

impl Refused {
    /// What a failed call means for whoever only wanted to know something.
    pub fn of(error: &Error) -> Self {
        let passes = error.retryable
            || matches!(
                error.code.as_str(),
                code::UNAVAILABLE | code::CANCELLED | code::OFFLINE
            );
        if passes {
            Self::Unavailable
        } else {
            Self::Storage
        }
    }

    pub fn answer(self) -> HttpResponse {
        let (status, code, message) = match self {
            Self::Invalid(message) => (400, "invalid_request", message),
            Self::UnknownAccount => (
                404,
                "unknown_account",
                "No linked account has that id.".to_owned(),
            ),
            Self::NoMessage => (404, "not_found", "No message has that id.".to_owned()),
            Self::NoRoute => (
                404,
                "not_found",
                "No such route. See /swagger.json.".to_owned(),
            ),
            Self::Method => (
                405,
                "method_not_allowed",
                "This route does not take that method.".to_owned(),
            ),
            Self::ContentType => (
                415,
                "unsupported_media_type",
                "Send application/json for text, multipart/form-data for files.".to_owned(),
            ),
            Self::QueueFull(limit) => (
                429,
                "queue_full",
                format!("This account already has {limit} messages waiting."),
            ),
            Self::UploadsFull => (
                429,
                "uploads_full",
                format!(
                    "This account's files waiting to send already take {} MiB.",
                    UPLOAD_BUDGET / 1024 / 1024
                ),
            ),
            Self::NotStored => (
                500,
                "storage",
                "The message could not be stored.".to_owned(),
            ),
            Self::Storage => (
                500,
                "storage",
                "The account's archive could not be read.".to_owned(),
            ),
            Self::Unavailable => (
                503,
                "account_unavailable",
                "The account did not answer. Try again.".to_owned(),
            ),
        };
        json(
            status,
            &json!({"error": {"code": code, "message": message}}),
        )
    }
}

pub(crate) fn json(status: u16, value: &impl Serialize) -> HttpResponse {
    HttpResponse {
        status,
        headers: vec![("content-type".to_owned(), "application/json".to_owned())],
        body: serde_json::to_string(value).unwrap_or_default(),
    }
}

pub(crate) fn swagger() -> HttpResponse {
    HttpResponse {
        status: 200,
        headers: vec![
            ("content-type".to_owned(), "application/json".to_owned()),
            // So a Swagger UI on another origin can read it. It holds no data.
            ("access-control-allow-origin".to_owned(), "*".to_owned()),
        ],
        body: SWAGGER.to_owned(),
    }
}

/// A job, wherever it stands.
pub(crate) fn job(
    status: u16,
    account: &str,
    id: &str,
    job: &Job,
    standing: &Standing,
) -> HttpResponse {
    json(status, &Shown::new(account, id, job, standing))
}

/// A message that is queued, and where to follow it.
pub(crate) fn accepted(account: &str, id: &str, of: &Job, standing: &Standing) -> HttpResponse {
    let mut answer = job(202, account, id, of, standing);
    let location = format!("/v1/messages/{id}");
    answer.headers.push(("location".to_owned(), location));
    answer
}
