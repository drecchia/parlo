//! Files what Parlo kept while this was a part of it: the bubbles, the marks
//! under what tools sent, and the bots' chats. The tools and the checks of
//! each chat are settings, which are Parlo's to move.
//!
//! What is filed twice is the same record, so an instance that ends in the
//! middle leaves nothing to undo: the next `ready` starts over, until Parlo
//! has nothing left.

use parlo_plugin_types::{
    ChatRef, Error, FinishLegacy, LegacyRows, MessageRef, Op, ReadLegacy, Record, RecordRef, Tree,
    UiKey, code,
};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::bubbles::put_note;
use super::orca::bot_chat;
use super::{Core, put_new};
use crate::host::HostCall;
use crate::tool_mentions::{Note, NoteKind, QueryState};
use crate::ui;

/// Of an account, with a note's id after it: the note was filed. Parlo may
/// give the same rows at each start, and the user may have deleted it since.
const FILED: &str = "filed/";

/// The branch's note, as its table had it.
#[derive(Deserialize)]
struct NoteRow {
    chat: ChatRef,
    note: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
struct BotRow {
    chat: ChatRef,
    bot: String,
    orca_chat: String,
}

#[derive(Deserialize)]
struct ChatRow {
    chat: ChatRef,
}

/// The rows of an item.
struct Old<T> {
    rows: Vec<T>,
    /// Some were not understood.
    skipped: bool,
}

impl<T> Default for Old<T> {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            skipped: false,
        }
    }
}

impl Core {
    pub(super) async fn adopt(&self) -> Result<(), Error> {
        let filing = self.filing.turn().await;
        let Some(chats) = self.old::<ChatRow>("external-tools.chats").await? else {
            return Ok(());
        };
        let mut skipped = chats.skipped;
        for row in chats.rows {
            self.draw_badge(&row.chat).await?;
        }
        let bots = self.old::<BotRow>("external-tools.orca-chats").await?;
        let bots = bots.unwrap_or_default();
        skipped |= bots.skipped;
        for row in bots.rows {
            let at = bot_chat(&row.chat, &row.bot);
            // One the bot got since stays.
            skipped |= !self
                .file(vec![put_new(at.owner, at.key, &row.orca_chat)])
                .await?;
        }
        drop(filing);
        let notes = self.old::<NoteRow>("external-tools.notes").await?;
        let notes = notes.unwrap_or_default();
        skipped |= notes.skipped;
        for row in notes.rows {
            skipped |= !self.adopt_note(row).await?;
        }
        self.call(HostCall::LegacyFinish(FinishLegacy { skipped }))
            .await
    }

    /// Whether nothing of it has to stay where it was.
    async fn adopt_note(&self, NoteRow { chat, note }: NoteRow) -> Result<bool, Error> {
        let id = note.get("id").and_then(Value::as_str).map(str::to_owned);
        // A kind the branch gained later is left there.
        let (Some(id), Ok(mut note)) = (id, serde_json::from_value::<Note>(note)) else {
            return Ok(false);
        };
        // The branch counted in seconds.
        note.at = note.at.saturating_mul(1000);
        match &mut note.kind {
            NoteKind::AutoSent { message } => {
                let key = UiKey::Message(MessageRef {
                    account: chat.account,
                    chat: chat.chat,
                    id: std::mem::take(message),
                });
                let mark = Tree::Band(ui::auto_sent_mark(&note.tool));
                return no_matter(self.set_tree("message-band", key, Some(mark)).await);
            }
            // Its answer cannot come any more.
            NoteKind::Query { state, .. } if *state == QueryState::Waiting => {
                *state = QueryState::Interrupted;
            }
            _ => {}
        }
        let filed = RecordRef::of_account(&chat.account, format!("{FILED}{id}"));
        let mut ops = vec![Op::Put(Record {
            if_absent: true,
            ..Record::new(filed, json!(true))
        })];
        // Its bubble is drawn with those that are left to draw.
        ops.extend(put_note(&chat, &id, &note));
        self.file(ops).await
    }

    /// Of a chat that was removed meanwhile nothing is kept, nor what is there
    /// or was before.
    async fn file(&self, ops: Vec<Op>) -> Result<bool, Error> {
        no_matter(self.batch(ops).await)
    }

    /// Every row of an item. `None` when Parlo has nothing for this plugin.
    async fn old<T: DeserializeOwned>(&self, item: &str) -> Result<Option<Old<T>>, Error> {
        let mut found = Old::default();
        let mut cursor = None;
        loop {
            let item = item.to_owned();
            let call = HostCall::LegacyRead(ReadLegacy { item, cursor });
            let page: LegacyRows = match self.call(call).await {
                Err(error) if error.code == code::CAPABILITY_DENIED => return Ok(None),
                page => page?,
            };
            for row in page.rows {
                match serde_json::from_value::<T>(row) {
                    Ok(row) => found.rows.push(row),
                    Err(_) => found.skipped = true,
                }
            }
            cursor = page.cursor;
            if cursor.is_none() {
                return Ok(Some(found));
            }
        }
    }
}

/// Takes a refusal that is about this row alone for an answer: `false` for one
/// that was too large, and has to stay where it was.
fn no_matter(done: Result<(), Error>) -> Result<bool, Error> {
    match done {
        Err(error)
            if matches!(
                error.code.as_str(),
                code::GONE | code::OUT_OF_SCOPE | code::EXISTS
            ) =>
        {
            Ok(true)
        }
        Err(error) if error.code == code::TOO_LARGE => Ok(false),
        done => done.map(|()| true),
    }
}
