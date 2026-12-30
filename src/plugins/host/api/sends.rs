//! The sends of a plugin's own: `outbox.send`, `outbox.withdraw`, and
//! `outbox.status` with an account.

use std::collections::HashMap;
use std::path::PathBuf;

use serde_json::Value;

use super::super::super::authorize::{Place, Thing};
use super::super::super::data::blobs::About;
use super::super::super::manifest::MESSAGES_SEND;
use super::super::super::types::{Error, PartContent, SendRequest, SendStatus, code};
use super::super::blobs::Blob;
use super::super::gate::Op;
use super::super::gate::made::{self, Call, Staged};
use super::{Asked, answer, parse};

/// More than one send's files may take together.
const MOST: u64 = 1 << 30;

/// The blob of a part, and what it says its file is.
fn file_of(part: &mut PartContent) -> Option<(&mut String, &mut Option<String>)> {
    match part {
        PartContent::Image { blob, mime, .. }
        | PartContent::Video { blob, mime, .. }
        | PartContent::Audio { blob, mime, .. }
        | PartContent::Document { blob, mime, .. } => Some((blob, mime)),
        PartContent::Text { .. } | PartContent::Location { .. } => None,
    }
}

impl Asked {
    pub(super) async fn send(&self, request: &str) -> Result<String, Error> {
        let mut send: SendRequest = self.named(request).await?;
        let account = send.chat.account.clone();
        self.may_send_from(&account)?;
        let files = self.stage_parts(&account, &mut send).await?;
        self.ask_worker(&account, Call::Send(Box::new(send), files))
            .await
    }

    pub(super) async fn sent(&self, request: &str) -> Result<String, Error> {
        let asked: SendStatus = parse(request)?;
        let account = asked.account.clone();
        self.may_send_from(&account)?;
        self.ask_worker(&account, Call::Status(asked)).await
    }

    pub(super) async fn withdraw(&self, request: &str) -> Result<String, Error> {
        let asked: SendStatus = parse(request)?;
        let account = asked.account.clone();
        self.may_send_from(&account)?;
        self.ask_worker(&account, Call::Withdraw(asked)).await
    }

    fn may_send_from(&self, account: &str) -> Result<(), Error> {
        let thing = Thing::Call(MESSAGES_SEND);
        // First what does not depend on the account.
        self.shared.allow(&self.live, thing, Place::App)?;
        self.ready(account)?;
        self.shared
            .allow(&self.live, thing, Place::Account(account))
    }

    async fn ask_worker(&self, account: &str, call: Call) -> Result<String, Error> {
        let live = self.live.clone();
        let value: Value = self
            .worker(account, |reply| {
                Op::Made(Box::new(made::Op::Ask { live, call, reply }))
            })
            .await?;
        answer(&value)
    }

    /// Copies the files of a send to where they stay until it left, and names
    /// them so in it. One the plugin has no more keeps its id: when the send is
    /// known by its token, it needs none.
    async fn stage_parts(
        &self,
        account: &str,
        send: &mut SendRequest,
    ) -> Result<Vec<Staged>, Error> {
        let folder = self.ready(account)?.folder.beside("sends");
        let mut known: HashMap<String, (String, Option<String>)> = HashMap::new();
        let mut files = Vec::new();
        let mut bytes = 0;
        for part in &mut send.parts {
            let Some((blob, mime)) = file_of(&mut part.what) else {
                continue;
            };
            if !known.contains_key(blob.as_str()) {
                let found = match self.path_of(blob).await {
                    Ok(found) => Some(found),
                    Err(error) if error.code == code::GONE => None,
                    Err(error) => return Err(error),
                };
                let now = match found {
                    Some((path, about)) => {
                        bytes += std::fs::metadata(&path).map_or(0, |file| file.len());
                        if bytes > MOST {
                            return Err(Error::new(code::FULL, "the files are too large"));
                        }
                        let guess = mime_guess2::from_path(&path);
                        let mime = about
                            .mime
                            .or_else(|| guess.first().map(|mime| mime.to_string()));
                        let folder = folder.clone();
                        let staged =
                            tokio::task::spawn_blocking(move || Staged::new(&folder, &path))
                                .await
                                .map_err(|_| {
                                    Error::new(code::FAILED, "a file could not be kept")
                                })??;
                        let name = staged.name.clone();
                        files.push(staged);
                        (name, mime)
                    }
                    None => (String::new(), None),
                };
                known.insert(blob.clone(), now);
            }
            if let Some((name, kind)) = known.get(blob.as_str()) {
                if mime.is_none() {
                    mime.clone_from(kind);
                }
                blob.clone_from(name);
            }
        }
        Ok(files)
    }

    async fn path_of(&self, blob: &str) -> Result<(PathBuf, About), Error> {
        Ok(match self.blob(blob)? {
            Blob::Message(message) => {
                let (_, path, about) = self.local(message, false).await?;
                (path, about)
            }
            Blob::Kept(kept) => (kept.path(), kept.about().clone()),
            Blob::File { path, about } => (path, about),
            Blob::Made {
                ref made,
                ref about,
            } => (made.path().to_owned(), about.clone()),
            blob @ Blob::Users { .. } => {
                let path = self.path_of_blob(&blob).await?;
                let Blob::Users { about, .. } = blob else {
                    return Err(Error::new(code::GONE, "there is no such file"));
                };
                (path, about)
            }
        })
    }
}
