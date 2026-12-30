//! Files what Parlo kept while this was a part of it: the translations, the
//! languages last chosen and the counters. The settings are Parlo's to move.
//!
//! A record that is there is newer and stays, so an instance that ends in the
//! middle leaves nothing to undo: the next `ready` starts over, until Parlo
//! has nothing left.

use parlo_plugin_types::{
    ChatRef, Error, FinishLegacy, LegacyRows, MessageRef, Op, Owner, Page, Query, ReadLegacy, code,
};
use std::collections::BTreeSet;

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::bands::{BAND, Shown};
use super::chats::{LANGUAGES, RECENT};
use super::requests::USAGE;
use super::{Core, REDRAW, app, put};
use crate::host::HostCall;
use crate::{Answer, Stored, Usage};

/// How the filing goes.
#[derive(Default)]
struct Filing {
    /// There were translations here before, so each is looked for.
    any: bool,
    /// Something could not be read or kept.
    skipped: bool,
}

#[derive(Deserialize)]
struct Recent {
    languages: Vec<String>,
}

#[derive(Deserialize)]
struct Row {
    message: MessageRef,
    target: String,
    source: String,
    /// None for a text that was in that language already.
    text: Option<String>,
    /// The one its band showed.
    #[serde(default)]
    newest: bool,
}

#[derive(Deserialize)]
struct Chat {
    chat: ChatRef,
}

impl Core {
    /// A page of an item, and where the next one starts. `None` when Parlo has
    /// nothing for this plugin.
    async fn old<T: DeserializeOwned>(
        &self,
        filing: &mut Filing,
        item: &str,
        cursor: Option<String>,
    ) -> Result<Option<(Vec<T>, Option<String>)>, Error> {
        let item = item.to_owned();
        let call = HostCall::LegacyRead(ReadLegacy { item, cursor });
        let LegacyRows { rows, cursor } = match self.call(call).await {
            Err(error) if error.code == code::CAPABILITY_DENIED => return Ok(None),
            rows => rows?,
        };
        let all = rows.len();
        let read = |row: Value| serde_json::from_value(row).ok();
        let rows: Vec<T> = rows.into_iter().filter_map(read).collect();
        filing.skipped |= rows.len() < all;
        Ok(Some((rows, cursor)))
    }

    /// What is the app's, unless there is something newer.
    pub(super) async fn adopt_usage(&self) -> Result<(), Error> {
        let filing = &mut Filing::default();
        let usage = self.old::<Usage>(filing, "translation.usage", None).await?;
        let Some((usage, _)) = usage else {
            return Ok(());
        };
        let recent = self.old::<Recent>(filing, "translation.recent", None);
        let recent = recent.await?;
        let mut ops = Vec::new();
        if let Some(usage) = usage.first()
            && self.get::<Value>(app(USAGE)).await?.is_none()
        {
            ops.push(put(Owner::default(), USAGE, usage));
        }
        if let Some(recent) = recent.and_then(|(recent, _)| recent.into_iter().next())
            && self.get::<Value>(app(RECENT)).await?.is_none()
        {
            ops.push(put(Owner::default(), RECENT, &recent.languages));
        }
        if ops.is_empty() {
            return Ok(());
        }
        self.batch(ops).await
    }

    /// The translations and the chats that have languages. Their bands, menus
    /// and lines are drawn after it.
    pub(super) async fn adopt(&self) -> Result<(), Error> {
        *self.filed.borrow_mut() = Some(BTreeSet::new());
        let adopted = self.adopt_rows().await;
        *self.filed.borrow_mut() = None;
        adopted
    }

    /// Notes what is filed while the old ones are, which is newer.
    pub(super) fn filed_meanwhile(&self, ops: &[Op]) {
        if let Some(filed) = &mut *self.filed.borrow_mut() {
            filed.extend(ops.iter().filter_map(|op| match op {
                Op::Put(record) => Some(record.at.clone()),
                Op::Delete(_) => None,
            }));
        }
    }

    async fn adopt_rows(&self) -> Result<(), Error> {
        let there: Page = self
            .call(HostCall::StoreList(Query {
                prefix: Stored::key(""),
                limit: Some(1),
                ..Query::default()
            }))
            .await?;
        let filing = &mut Filing {
            any: !there.records.is_empty(),
            skipped: false,
        };
        let mut cursor = None;
        loop {
            let page = self
                .old::<Row>(filing, "translation.messages", cursor)
                .await?;
            let Some((rows, next)) = page else {
                return Ok(());
            };
            self.file(filing, rows.into_iter().map(records).collect())
                .await?;
            cursor = next;
            if cursor.is_none() {
                break;
            }
        }
        loop {
            let page = self
                .old::<Chat>(filing, "translation.chats", cursor)
                .await?;
            let (chats, next) = page.unwrap_or_default();
            let of = |chat: Chat| vec![put(Owner::Chat(chat.chat), LANGUAGES, &true)];
            self.file(filing, chats.into_iter().map(of).collect())
                .await?;
            cursor = next;
            if cursor.is_none() {
                break;
            }
        }
        // Before Parlo forgets them: an instance that ends right after still
        // leaves the drawing to the next.
        self.batch(vec![put(Owner::default(), REDRAW, &true)])
            .await?;
        let skipped = filing.skipped;
        self.call(HostCall::LegacyFinish(FinishLegacy { skipped }))
            .await
    }

    /// Files what is not there. Each part goes whole or not at all.
    async fn file(&self, filing: &mut Filing, mut parts: Vec<Vec<Op>>) -> Result<(), Error> {
        if filing.any {
            for part in &mut parts {
                let mut absent = Vec::new();
                for op in part.drain(..) {
                    let there = match &op {
                        Op::Put(record) => self.get::<Value>(record.at.clone()).await?.is_some(),
                        Op::Delete(_) => false,
                    };
                    if !there {
                        absent.push(op);
                    }
                }
                *part = absent;
            }
        }
        match self.file_now(parts.concat()).await {
            Err(error) if !error.retryable => {}
            filed => return filed,
        }
        for part in parts {
            match self.file_now(part).await {
                Err(error) if error.code == code::GONE => {}
                // No room for it, or not to be seen any more.
                Err(error)
                    if matches!(error.code.as_str(), code::OUT_OF_SCOPE | code::TOO_LARGE) =>
                {
                    filing.skipped = true;
                }
                filed => filed?,
            }
        }
        Ok(())
    }

    /// Without what was filed since it was looked for. What is filed after this
    /// call replaces the old.
    async fn file_now(&self, mut ops: Vec<Op>) -> Result<(), Error> {
        if let Some(filed) = &*self.filed.borrow() {
            ops.retain(|op| match op {
                Op::Put(record) => !filed.contains(&record.at),
                Op::Delete(_) => true,
            });
        }
        if ops.is_empty() {
            return Ok(());
        }
        self.call(HostCall::StoreBatch(ops)).await
    }
}

fn records(row: Row) -> Vec<Op> {
    let of = || Owner::Message(row.message.clone());
    let shown = row.newest && row.text.is_some();
    let stored = Stored {
        target: row.target.clone(),
        source: row.source,
        answer: row.text.map_or(Answer::Same, Answer::Text),
    };
    let mut ops = vec![put(of(), &Stored::key(&row.target), &stored)];
    if shown {
        let target = row.target;
        let asked = false;
        ops.push(put(of(), BAND, &Shown { target, asked }));
    }
    ops
}
