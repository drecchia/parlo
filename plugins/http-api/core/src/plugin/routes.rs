//! The routes. The host took the token, and the slashes at both ends of a
//! path do not matter, to it neither.

use parlo_plugin_types::{Account, AccountState, HttpRequest, HttpResponse};
use serde::Serialize;
use serde_json::json;

use super::Core;
use super::queue::Found;
use crate::answer::{self, Refused};
use crate::form::NewMessage;
use crate::host::HostCall;

/// One account's queue.
#[derive(Serialize)]
struct QueueInfo {
    account: String,
    queued: usize,
    sending: usize,
    connected: bool,
}

impl Core {
    pub(super) async fn route(&self, cause: &str, request: &HttpRequest) -> HttpResponse {
        let segments: Vec<&str> = request.path.trim_matches('/').split('/').collect();
        let account = parameter(&request.query, "account");
        let answered = match (request.method.as_str(), segments.as_slice()) {
            ("GET", ["swagger.json"]) => Ok(answer::swagger()),
            ("GET", ["v1", "health"]) => self.health().await,
            ("POST", ["v1", "messages"]) => self.post_message(cause, request).await,
            ("GET", ["v1", "messages", id]) => self.status(account, id).await,
            ("DELETE", ["v1", "messages", id]) => self.cancel(account, id).await,
            ("GET", ["v1", "queue"]) => self.counts(account).await,
            (_, ["v1", "messages"] | ["v1", "messages", _] | ["v1", "queue"]) => {
                Err(Refused::Method)
            }
            _ => Err(Refused::NoRoute),
        };
        answered.unwrap_or_else(Refused::answer)
    }

    async fn health(&self) -> Result<HttpResponse, Refused> {
        let version: String = self
            .call(HostCall::Version)
            .await
            .map_err(|error| Refused::of(&error))?;
        let health = json!({"status": "ok", "version": version});
        Ok(answer::json(200, &health))
    }

    async fn post_message(
        &self,
        cause: &str,
        request: &HttpRequest,
    ) -> Result<HttpResponse, Refused> {
        let content_type = request.header("content-type").unwrap_or_default();
        let (account, message) = {
            // Waits its turn rather than failing.
            let _reading = self.uploads.turn().await;
            self.read_message(cause, content_type).await?
        };
        let account = self.pick(account).await?;
        let to = self.destination(&account, &message).await?;
        self.enqueue(&account, to, message).await
    }

    /// The canonical id of the chat, once it is certain that such a message can
    /// go to it.
    async fn destination(&self, account: &str, message: &NewMessage) -> Result<String, Refused> {
        let to = self.canonical(account, &message.to).await?.ok_or_else(|| {
            Refused::Invalid("`to` is neither a phone number in E.164 nor a WhatsApp JID.".into())
        })?;
        match &message.file {
            Some(file) if !message.kind.takes(&file.mime) => Err(Refused::Invalid(format!(
                "A {} message cannot carry a {} file.",
                message.kind.as_str(),
                file.mime
            ))),
            _ => Ok(to),
        }
    }

    async fn status(&self, account: Option<&str>, id: &str) -> Result<HttpResponse, Refused> {
        for account in self.candidates(account).await? {
            if has_no_jobs(&account) {
                continue;
            }
            let account = account.account;
            if let Some((job, standing)) = self.look_up(&account, id).await? {
                return Ok(answer::job(200, &account, id, &job, &standing));
            }
        }
        Err(Refused::NoMessage)
    }

    async fn cancel(&self, account: Option<&str>, id: &str) -> Result<HttpResponse, Refused> {
        for account in self.candidates(account).await? {
            if has_no_jobs(&account) {
                continue;
            }
            let account = account.account;
            match self.take_back(&account, id).await? {
                Found::Cancelled(job, standing) => {
                    return Ok(answer::job(200, &account, id, &job, &standing));
                }
                Found::TooLate(job, standing) => {
                    return Ok(answer::job(409, &account, id, &job, &standing));
                }
                Found::Nothing => {}
            }
        }
        Err(Refused::NoMessage)
    }

    async fn counts(&self, account: Option<&str>) -> Result<HttpResponse, Refused> {
        let mut accounts = Vec::new();
        for of in self.candidates(account).await? {
            let (queued, sending) = if has_no_jobs(&of) {
                (0, 0)
            } else {
                self.count(&of.account).await?
            };
            accounts.push(QueueInfo {
                account: of.account,
                queued,
                sending,
                connected: of.state == AccountState::Connected,
            });
        }
        if account.is_some() && accounts.is_empty() {
            return Err(Refused::UnknownAccount);
        }
        let limit = self.limit().await?;
        let queue = json!({"limit": limit, "accounts": accounts});
        Ok(answer::json(200, &queue))
    }

    /// The named account, or the only one; else the answer that says why not.
    async fn pick(&self, account: Option<String>) -> Result<String, Refused> {
        let accounts = self.candidates(None).await?;
        let mut ids: Vec<String> = accounts
            .into_iter()
            .map(|account| account.account)
            .collect();
        match account {
            Some(wanted) if ids.contains(&wanted) => Ok(wanted),
            Some(_) => Err(Refused::UnknownAccount),
            None if ids.len() == 1 => Ok(ids.remove(0)),
            None => Err(Refused::Invalid(format!(
                "Several accounts are linked: name one in `account` ({}).",
                ids.join(", ")
            ))),
        }
    }

    /// The named account, or all of them.
    async fn candidates(&self, account: Option<&str>) -> Result<Vec<Account>, Refused> {
        let mut accounts = self.accounts().await.map_err(|error| Refused::of(&error))?;
        if let Some(wanted) = account {
            accounts.retain(|account| account.account == wanted);
        }
        Ok(accounts)
    }
}

/// One nobody linked yet keeps nothing, and must not hide the others.
fn has_no_jobs(account: &Account) -> bool {
    !account.open
        && matches!(
            account.state,
            AccountState::NeedsLinking | AccountState::LoggedOut
        )
}

/// A query parameter, as sent: account ids need no decoding.
fn parameter<'a>(query: &'a str, key: &str) -> Option<&'a str> {
    query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(name, _)| *name == key)
        .map(|(_, value)| value)
        .filter(|value| !value.is_empty())
}
