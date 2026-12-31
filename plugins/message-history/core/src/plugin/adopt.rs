//! Files the versions Parlo kept while this was a part of it. The settings
//! are Parlo's to move.
//!
//! What is filed twice is the same record, so an instance that ends in the
//! middle leaves nothing to undo: the next `ready` starts over, until Parlo
//! has nothing left.

use parlo_plugin_types::{
    Content, Error, Files, FinishLegacy, LegacyRows, MessageRef, ReadLegacy, code,
};
use serde::Deserialize;
use serde_json::Value;

use super::{Plugin, seconds};
use crate::content::is_version;
use crate::host::{Host, HostCall};
use crate::record::legacy_key;
use crate::{Revision, RevisionKind};

const ITEM: &str = "message-history.versions";

#[derive(Deserialize)]
struct Row {
    message: MessageRef,
    number: u32,
    kind: RevisionKind,
    content: Content,
    /// Unix milliseconds.
    at: i64,
    #[serde(default)]
    blobs: Files,
}

/// What became of some rows.
#[derive(Default)]
struct Filed {
    any: bool,
    /// Not all of them were kept whole, so Parlo has to keep where they were.
    skipped: bool,
}

impl<H: Host> Plugin<H> {
    pub(super) async fn adopt(&self) -> Result<(), Error> {
        let mut cursor = None;
        let mut filed = false;
        let mut skipped = false;
        loop {
            let read = HostCall::LegacyRead(ReadLegacy {
                item: ITEM.to_owned(),
                cursor,
            });
            let page: LegacyRows = match self.call(read).await {
                Err(error) if error.code == code::CAPABILITY_DENIED => return Ok(()),
                page => page?,
            };
            let page_filed = self.file(page.rows).await?;
            filed |= page_filed.any;
            skipped |= page_filed.skipped;
            cursor = page.cursor;
            if cursor.is_none() {
                break;
            }
        }
        if filed {
            // Before Parlo forgets them: an instance that ends right after
            // still leaves their menus to the next.
            self.redraw_all().await?;
        }
        let end = HostCall::LegacyFinish(FinishLegacy { skipped });
        self.call::<Value>(end).await.map(drop)
    }

    async fn file(&self, rows: Vec<Value>) -> Result<Filed, Error> {
        let _turn = self.turns.turn().await;
        let setting = self.setting().await?;
        // Turned off since: what the user had deleted does not come back.
        if !setting.enabled {
            return Ok(Filed::default());
        }
        let cutoff = setting.cutoff(self.host.now());
        let mut filed = Filed::default();
        let mut unread = 0;
        for row in rows {
            let Ok(row) = serde_json::from_value::<Row>(row) else {
                unread += 1;
                continue;
            };
            let at = seconds(row.at);
            if cutoff.is_some_and(|cutoff| at < cutoff) || !is_version(&row.content) {
                continue;
            }
            let revision = Revision {
                number: row.number,
                kind: row.kind,
                content: row.content,
                at,
            };
            let key = legacy_key(at, row.number);
            match self.keep(&row.message, key, &revision, row.blobs).await {
                // Removed meanwhile, or never to be seen here.
                Err(error) if matches!(error.code.as_str(), code::GONE | code::OUT_OF_SCOPE) => {}
                // It stays where it was, and so does a file without room.
                Err(error) if error.code == code::TOO_LARGE => filed.skipped = true,
                done => {
                    filed.skipped |= !done?;
                    filed.any = true;
                }
            }
        }
        if unread > 0 {
            filed.skipped = true;
            self.host.log(&format!(
                "{unread} versions from before were not understood"
            ));
        }
        Ok(filed)
    }
}
