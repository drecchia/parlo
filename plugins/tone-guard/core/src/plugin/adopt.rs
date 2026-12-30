//! Files the questions Parlo kept while this was a part of it, so that no
//! scenario is compiled again. The scenarios themselves are settings, which
//! Parlo moves.
//!
//! What is filed twice is the same record, so an instance that ends in the
//! middle leaves nothing to undo: the next `ready` starts over, until Parlo
//! has nothing left.

use parlo_plugin_types::{FinishLegacy, LegacyRows, ReadLegacy};
use serde::Deserialize;

use super::*;
use crate::Compiled;

#[derive(Deserialize)]
struct OfChat {
    chat: ChatRef,
    #[serde(default, deserialize_with = "crate::lenient")]
    compiled: Option<Compiled>,
}

impl<H: Host> Plugin<H> {
    /// A page of an item, whether some of it did not read, and where the next
    /// one starts. `None` when Parlo has nothing for this plugin.
    async fn old<T: DeserializeOwned>(
        &self,
        item: &str,
        cursor: Option<String>,
    ) -> Result<Option<(Vec<T>, bool, Option<String>)>, Error> {
        let item = item.to_owned();
        let call = HostCall::LegacyRead(ReadLegacy { item, cursor });
        let rows = match self.host.call(call).await {
            Err(error) if error.code == code::CAPABILITY_DENIED => return Ok(None),
            rows => rows?,
        };
        let LegacyRows { rows, cursor } = serde_json::from_value(rows).map_err(|_| unreadable())?;
        let all = rows.len();
        let read = |row: Value| serde_json::from_value(row).ok();
        let rows: Vec<T> = rows.into_iter().filter_map(read).collect();
        let skipped = rows.len() < all;
        Ok(Some((rows, skipped, cursor)))
    }

    /// The global scenario's, unless there are some.
    pub(super) async fn adopt_questions(&self) -> Result<(), Error> {
        let Some((rows, ..)) = self.old::<InUse>("tone-guard.compiled", None).await? else {
            return Ok(());
        };
        let at = records::of_app(records::IN_USE);
        match rows.into_iter().next() {
            Some(old) if self.get::<InUse>(at.clone()).await?.is_none() => {
                self.write(vec![put(at, old)]).await
            }
            _ => Ok(()),
        }
    }

    /// Those of the chats with a scenario of their own, whose menu and line
    /// are drawn with them.
    pub(super) async fn adopt(&self) -> Result<(), Error> {
        let (mut cursor, mut skipped) = (None, false);
        loop {
            let page = self.old("tone-guard.compiled-chats", cursor).await?;
            let Some((chats, left_out, next)) = page else {
                return Ok(());
            };
            skipped |= left_out;
            for OfChat { chat, compiled } in chats {
                match self.adopt_chat(&chat, compiled).await {
                    Err(error) if error.code == code::GONE => {}
                    // Not to be seen any more.
                    Err(error) if error.code == code::OUT_OF_SCOPE => skipped = true,
                    filed => filed?,
                }
            }
            cursor = next;
            if cursor.is_none() {
                break;
            }
        }
        let done = HostCall::LegacyFinish(FinishLegacy { skipped });
        self.host.call(done).await.map(drop)
    }

    async fn adopt_chat(&self, chat: &ChatRef, compiled: Option<Compiled>) -> Result<(), Error> {
        let at = records::of_chat(chat);
        // What was compiled or failed here since is newer.
        if compiled.is_some() && self.get::<Kept>(at.clone()).await?.is_none() {
            let failed = None;
            self.write(vec![put(at, Kept { compiled, failed })]).await?;
        }
        self.draw_chat(chat).await
    }
}
