//! `http.fetch`, `process.*`, `ui.copy` and the message box: what a plugin does
//! outside its own drawing and records.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::oneshot;

use super::super::super::authorize::{Place, Thing};
use super::super::super::exits::process;
use super::super::super::exits::program::Command;
use super::super::super::exits::{secrets, web};
use super::super::super::manifest::{COMPOSER_EDIT, NET_HTTP, PROCESS_EXEC};
use super::super::super::types::{
    Body, CompareAndSet, CopyText, Error, Fetch, FormField, GiveFile, GivenFile, Run, code,
};
use super::super::blobs::Blob;
use super::super::exits::Compose;
use super::super::gate::Op;
use super::super::{News, lock, unavailable};
use super::{Asked, answer, empty, parse};
use crate::proxy;

/// The files of one request, and the way out.
struct Outside {
    files: BTreeMap<String, PathBuf>,
}

impl web::Outside for Outside {
    fn proxy(&self, host: &str) -> Result<Option<reqwest::Proxy>, Error> {
        let Some(proxy) = proxy::from_settings().or_else(|| proxy::from_env(host)) else {
            return Ok(None);
        };
        reqwest::Proxy::all(proxy.url())
            .map(Some)
            .map_err(|_| Error::new(code::UNREACHABLE, "the proxy cannot be used"))
    }

    fn blob(&self, id: &str) -> Result<PathBuf, Error> {
        self.files.get(id).cloned().ok_or_else(gone)
    }
}

fn gone() -> Error {
    Error::new(code::GONE, "this instance was given no such blob")
}

fn denied(message: &str) -> Error {
    Error::new(code::CAPABILITY_DENIED, message)
}

/// Ends when one of these messages is removed.
async fn removed(messages: Vec<oneshot::Receiver<std::convert::Infallible>>) {
    if messages.is_empty() {
        std::future::pending::<()>().await;
    }
    drop(futures_util::future::select_all(messages).await);
}

impl Asked {
    /// Where the file of a blob is now.
    async fn file(&self, blob: &Blob) -> Result<PathBuf, Error> {
        Ok(match blob {
            Blob::Message(message) => self.local(message.clone(), false).await?.1,
            Blob::Kept(kept) => kept.path(),
            Blob::File { path, .. } => path.clone(),
        })
    }

    pub(super) async fn fetch(&self, request: &str) -> Result<String, Error> {
        let asked: Fetch = parse(request)?;
        self.shared
            .allow(&self.live, Thing::Call(NET_HTTP), Place::App)?;
        // Kept until the end: a file a record let go of stays as long.
        let mut blobs = Vec::new();
        let mut files = BTreeMap::new();
        let mut watched = Vec::new();
        if let Some(Body::Form { form }) = &asked.body {
            for field in form {
                let FormField::File { blob: id, .. } = field else {
                    continue;
                };
                let blob = self.blob(id)?;
                if let Blob::Message(message) = &blob {
                    watched.push(self.shared.upload_of(message)?);
                }
                files.insert(id.clone(), self.file(&blob).await?);
                blobs.push(blob);
            }
        }
        let (shared, live) = (Arc::clone(&self.shared), Arc::clone(&self.live));
        let url = asked.url.clone();
        let target = tokio::task::spawn_blocking(move || {
            secrets::target(
                &*shared.keyring(),
                &live.id,
                &live.manifest.settings,
                |key| Some(shared.list_of(&live, key)),
                &url,
                // What the user agreed to, not what the manifest says by now.
                live.grant().consent.lan,
            )
        });
        let target = target
            .await
            .map_err(|_| Error::new(code::FAILED, "the address could not be read"))??;
        // Last, right before something leaves.
        self.shared
            .may_start(&self.live.id, asked.cause.as_deref())
            .await?;
        let elsewhere = lock(&self.shared.exits.elsewhere).clone();
        if let Some(elsewhere) = elsewhere {
            return answer(&elsewhere.fetch(target.url().as_str(), asked)?);
        }
        proxy::https_ready();
        answer(&web::fetch(&target, asked, &Outside { files }, removed(watched)).await?)
    }

    pub(super) async fn run(&self, request: &str) -> Result<String, Error> {
        let asked: Run = parse(request)?;
        self.shared
            .allow(&self.live, Thing::Call(PROCESS_EXEC), Place::App)?;
        let grant = self.live.grant();
        let commands = &grant.consent.commands;
        let command: Command = commands
            .iter()
            .find(|command| command.name == asked.command)
            .cloned()
            .ok_or_else(|| denied("the manifest does not name this command"))?;
        let elsewhere = lock(&self.shared.exits.elsewhere).clone();
        if let Some(elsewhere) = elsewhere {
            self.shared
                .may_start(&self.live.id, asked.cause.as_deref())
                .await?;
            return answer(&elsewhere.run(asked)?);
        }
        let plugin = self.live.id.clone();
        let of = command.clone();
        let program = self
            .shared
            .files()
            .ask(move |files| files.program(&plugin, &of))
            .await??;
        self.shared
            .may_start(&self.live.id, asked.cause.as_deref())
            .await?;
        let run = process::Run {
            program,
            arguments: asked.args,
            env_remove: command.env_remove,
            folder: std::env::home_dir().unwrap_or_else(std::env::temp_dir),
            private: self.shared.commands_folder(),
            timeout_ms: asked.timeout_ms,
            max_output: asked.max_output,
        };
        answer(&process::run(run, std::future::pending()).await?)
    }

    pub(super) async fn give_file(&self, request: &str) -> Result<String, Error> {
        let GiveFile { blob, name } = parse(request)?;
        self.shared
            .allow(&self.live, Thing::Call(PROCESS_EXEC), Place::App)?;
        let blob = self.blob(&blob)?;
        let plugin = self.live.id.clone();
        let path = match &blob {
            Blob::Message(message) => {
                let (message, path, _) = self.local(message.clone(), false).await?;
                let account = message.account.clone();
                self.worker(&account, |reply| Op::Hand {
                    plugin,
                    chat: message.chat,
                    path,
                    name,
                    reply,
                })
                .await?
            }
            other => {
                let path = self.file(other).await?;
                self.shared
                    .files()
                    .ask(move |files| files.hand(&plugin, path, &name))
                    .await??
            }
        };
        let path = path
            .into_os_string()
            .into_string()
            .map_err(|_| Error::new(code::FAILED, "the path of the file cannot be written"))?;
        answer(&GivenFile { path })
    }

    pub(super) fn copy_text(&self, request: &str) -> Result<String, Error> {
        let CopyText { text, cause } = parse(request)?;
        self.shared.answers_a_click(&self.live.id, &cause)?;
        self.shared.tell(News::Copy(text));
        empty()
    }

    pub(super) async fn compose(&self, request: &str) -> Result<String, Error> {
        /// The window answers within a frame, unless it is not drawn at all.
        const PATIENCE: Duration = Duration::from_secs(10);
        let set: CompareAndSet = parse(request)?;
        self.shared
            .allow_chat(&self.live, Thing::Call(COMPOSER_EDIT), &set.chat)?;
        match (&set.how, &set.cause) {
            (Some(_), cause) => {
                self.shared
                    .answers_the_user(&self.live.id, cause.as_deref(), Some(&set.chat))?
            }
            (None, _) if set.expect.is_empty() => {
                return Err(Error::new(code::INVALID_PARAMS, "say what to write over"));
            }
            (None, _) => {}
        }
        let (reply, done) = oneshot::channel();
        self.shared.compose(Compose { set, reply });
        tokio::time::timeout(PATIENCE, done)
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_else(|| Err(unavailable("the window did not answer")))?;
        empty()
    }
}
