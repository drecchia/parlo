//! `legacy.read` and `legacy.finish`: what an official plugin files itself of
//! the feature it takes the place of.

use std::time::{Duration, Instant};

use super::super::super::authorize::Thing;
use super::super::super::changes::jpeg;
use super::super::super::legacy::archive::Page;
use super::super::super::legacy::{Item, calls};
use super::super::super::types::{ChatRef, Error, FinishLegacy, LegacyRows, ReadLegacy, code};
use super::super::gate::Op;
use super::super::legacy::{Given, PICTURE, Turn};
use super::{Asked, answer, empty, parse};

/// How long the first page waits for the accounts, which open while the plugin
/// starts. One that comes later has its turn at the next start.
const PATIENCE: Duration = Duration::from_secs(60);
const LOOK: Duration = Duration::from_millis(100);

impl Asked {
    pub(super) async fn read_legacy(&self, request: &str) -> Result<String, Error> {
        let ReadLegacy {
            item,
            cursor,
            account: only,
        } = parse(request)?;
        self.take_back(Given::default());
        let item = self
            .shared
            .of_due(&self.live.id, |due| due.feature.item(&item))
            .ok_or_else(nothing)?
            .ok_or_else(|| Error::new(code::INVALID_PARAMS, "there is no such item"))?;
        if item.is_app() {
            let rows = self
                .shared
                .of_due(&self.live.id, |due| due.app_rows(item))
                .unwrap_or_default();
            return answer(&LegacyRows { rows, cursor: None });
        }
        let foreign = || Error::new(code::INVALID_PARAMS, "`cursor` is not one an answer had");
        let cursor: Option<(String, i64)> = cursor
            .map(|cursor| serde_json::from_str(&cursor).map_err(|_| foreign()))
            .transpose()?;
        if let Some(account) = only {
            let after = match cursor {
                Some((of, after)) if of == account => after,
                Some(_) => return Err(foreign()),
                None => 0,
            };
            return self.rows_of(account, item, after).await;
        }
        let (account, after) = match cursor {
            Some(cursor) => cursor,
            None => {
                self.accounts_open().await;
                (String::new(), 0)
            }
        };
        let (accounts, _) = self.shared.legacy_accounts(&self.live.id);
        for at in accounts.into_iter().filter(|at| *at >= account) {
            let after = if at == account { after } else { 0 };
            let (rows, next) = self.page_of(&at, item, after).await?;
            if !rows.is_empty() || next.is_some() {
                // Without `next`, the row after the last there can be.
                let cursor = (at, next.unwrap_or(i64::MAX));
                return answer(&LegacyRows {
                    rows,
                    cursor: serde_json::to_string(&cursor).ok(),
                });
            }
        }
        answer(&LegacyRows::default())
    }

    /// A page of one account, without waiting for it or for the others.
    async fn rows_of(
        &self,
        account: String,
        item: &'static Item,
        after: i64,
    ) -> Result<String, Error> {
        let lost = || Error::new(code::FAILED, "what this account kept could not be read");
        match self.shared.legacy_account(&self.live.id, &account) {
            Turn::Ready => {}
            Turn::Waits => {
                let error = Error::new(code::UNAVAILABLE, "the account is not open");
                return Err(error.retryable());
            }
            Turn::Lost => return Err(lost()),
            Turn::Unknown => return Err(Error::new(code::NOT_FOUND, "there is no such account")),
        }
        let (rows, next) = self.page_of(&account, item, after).await?;
        if self.shared.legacy_account(&self.live.id, &account) == Turn::Lost {
            return Err(lost());
        }
        answer(&LegacyRows {
            rows,
            cursor: next.and_then(|next| serde_json::to_string(&(account, next)).ok()),
        })
    }

    /// The files of the last page are filed, or never will be.
    fn take_back(&self, next: Given) {
        if let Some(last) = self.shared.of_due(&self.live.id, |due| due.give(next)) {
            last.take_back(&self.live.blobs);
        }
    }

    /// Gives the instance ids for the files that go with a page's rows. A
    /// picture that cannot be written out is left out: the row says the rest.
    fn give_files(&self, page: &mut Page) {
        let mut given = Given::default();
        for (at, held) in std::mem::take(&mut page.files) {
            let mut blobs = serde_json::Map::new();
            if let Some(file) = held.file {
                let id = self.live.blobs.give_file(file, held.about);
                blobs.insert("file".into(), id.clone().into());
                given.ids.push(id);
            }
            if let Some(picture) = held.thumbnail {
                let written = tempfile::Builder::new()
                    .prefix(PICTURE)
                    .suffix(".jpg")
                    .tempfile_in(&self.shared.folder)
                    .and_then(|mut file| {
                        std::io::Write::write_all(&mut file, &picture)?;
                        file.into_temp_path().keep().map_err(|error| error.error)
                    });
                if let Ok(path) = written {
                    let id = self.live.blobs.give_file(path.clone(), jpeg());
                    blobs.insert("thumbnail".into(), id.clone().into());
                    given.ids.push(id);
                    given.written.push(path);
                }
            }
            if !blobs.is_empty() {
                page.rows[at]["blobs"] = blobs.into();
            }
        }
        self.take_back(given);
    }

    /// Names the sound of a call by the folder it is in. One that is in none the
    /// plugin may read is not named.
    fn name_audio(&self, row: &mut serde_json::Value) {
        let Some(path) = row.as_object_mut().and_then(|row| row.remove(calls::AUDIO)) else {
            return;
        };
        let path = std::path::PathBuf::from(path.as_str().unwrap_or_default());
        for root in self.shared.folders_of(&self.live).0 {
            let Ok(inside) = path.strip_prefix(&root.path) else {
                continue;
            };
            let parts = inside
                .components()
                .map(|part| part.as_os_str().to_string_lossy());
            let inside = parts.collect::<Vec<_>>().join("/");
            row["file"] = serde_json::json!({ "root": root.id, "path": inside });
            return;
        }
    }

    async fn accounts_open(&self) {
        let until = Instant::now() + PATIENCE;
        while self.shared.legacy_accounts(&self.live.id).1 && Instant::now() < until {
            tokio::time::sleep(LOOK).await;
        }
    }

    async fn page_of(
        &self,
        account: &str,
        item: &'static Item,
        after: i64,
    ) -> Result<(Vec<serde_json::Value>, Option<i64>), Error> {
        let (shared, live) = (self.shared.clone(), self.live.clone());
        let of = account.to_owned();
        let page = self
            .shared
            .files()
            .ask(move |files| {
                files.legacy_page(&live.id, &of, item, after, |chat| {
                    let chat = ChatRef {
                        account: of.clone(),
                        chat: chat.to_owned(),
                    };
                    shared.allow_chat(&live, Thing::Own, &chat).is_ok()
                })
            })
            .await?;
        match page {
            Ok(mut page) => {
                self.give_files(&mut page);
                for row in &mut page.rows {
                    self.name_audio(row);
                }
                self.shared.of_due(&self.live.id, |due| {
                    due.handed(account, item, page.after.is_none(), page.withheld);
                });
                Ok((page.rows, page.after))
            }
            Err(error) if error.retryable => Err(error),
            // It is not finished then, and keeps no other account from coming.
            Err(error) => {
                self.shared.of_due(&self.live.id, |due| due.failed(account));
                self.shared.ask_for_old(&self.live.id);
                let text = format!(
                    "What was kept in an account before this was a plugin could not be read ({}). It is still there, and the next start tries again.",
                    error.code
                );
                self.shared.log(&self.live.id, "parlo", &text);
                Ok((Vec::new(), None))
            }
        }
    }

    pub(super) async fn finish_legacy(&self, request: &str) -> Result<String, Error> {
        let FinishLegacy { skipped } = parse(request)?;
        self.take_back(Given::default());
        let access = self
            .shared
            .of_due(&self.live.id, |due| due.access.clone())
            .ok_or_else(nothing)?;
        let until = Instant::now() + PATIENCE;
        let (accounts, all) = loop {
            let ended = self.shared.legacy_ended(&self.live.id);
            // Who takes over only settings never read a row, which would have
            // waited for the accounts.
            let waits = ended.0.iter().any(|(account, _)| {
                self.shared.legacy_account(&self.live.id, account) == Turn::Waits
            });
            if !waits || Instant::now() >= until {
                break ended;
            }
            tokio::time::sleep(LOOK).await;
        };
        let mut left_out = skipped;
        for (account, withheld) in accounts {
            let partly = withheld || skipped;
            left_out |= partly;
            let plugin = self.live.id.clone();
            self.worker(&account, |reply| Op::FinishAdoption {
                plugin,
                partly,
                reply,
            })
            .await?;
        }
        if all {
            let plugin = self.live.id.clone();
            self.shared
                .files()
                .ask(move |files| files.legacy_finished(&plugin, left_out, &access))
                .await??;
            self.shared.legacy_over(&self.live.id);
        }
        empty()
    }
}

fn nothing() -> Error {
    Error::new(
        code::CAPABILITY_DENIED,
        "there is nothing for this plugin to take over",
    )
}
