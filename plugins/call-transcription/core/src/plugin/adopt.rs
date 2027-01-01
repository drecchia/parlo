//! Files the calls Parlo recorded while this was a part of it. The settings
//! are Parlo's to move, and the files stay where they are.
//!
//! What is filed twice is the same record, so an instance that ends in the
//! middle leaves nothing to undo: the next `ready` starts over, until Parlo
//! has nothing left.

use parlo_plugin_types::{
    CallRef, Error, FinishLegacy, Label, LegacyRows, Op, ReadLegacy, Record as Stored, code,
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{CALL, Plugin, of_call};
use crate::host::{Host, HostCall};
use crate::{Record, State};

const ITEM: &str = "call-transcription.calls";

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
struct Row {
    call: CallRef,
    /// When it began, Unix milliseconds.
    at: i64,
    #[serde(default)]
    from_me: bool,
    state: State,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    error: Option<String>,
    /// The recording, when it is in a folder the plugin may read.
    #[serde(default)]
    file: Option<File>,
}

#[derive(Deserialize)]
struct File {
    root: String,
    path: String,
}

impl Row {
    fn record(self) -> Record {
        let File { root, path } = self.file.unwrap_or(File {
            root: String::new(),
            path: String::new(),
        });
        let stem = path.rsplit_once('.').map_or(&*path, |(stem, _)| stem);
        Record {
            began: self.at.div_euclid(1_000),
            from_me: self.from_me,
            state: self.state,
            root,
            stem: stem.to_owned(),
            audio: Some(path.clone())
                .filter(|path| !path.is_empty())
                .into_iter()
                .collect(),
            seconds: None,
            text: self.text,
            error: self.error.map(Label::Text),
            parts: None,
            undrawn: false,
        }
    }
}

impl<H: Host> Plugin<H> {
    pub(super) async fn adopt(&self) -> Result<(), Error> {
        let mut cursor = None;
        let mut skipped = false;
        loop {
            let read = HostCall::LegacyRead(ReadLegacy {
                item: ITEM.to_owned(),
                cursor,
                ..ReadLegacy::default()
            });
            let page: LegacyRows = match self.call(read).await {
                Err(error) if error.code == code::CAPABILITY_DENIED => return Ok(()),
                page => page?,
            };
            skipped |= self.file_rows(page.rows).await?;
            cursor = page.cursor;
            if cursor.is_none() {
                break;
            }
        }
        // Before Parlo forgets them: an instance that ends right after still
        // finds them, but no `ready` would draw them.
        self.redraw(None, |_| true).await?;
        let end = HostCall::LegacyFinish(FinishLegacy { skipped });
        self.call::<Value>(end).await.map(drop)
    }

    /// Whether some rows could not be kept, so that Parlo has to keep where
    /// they were.
    async fn file_rows(&self, rows: Vec<Value>) -> Result<bool, Error> {
        let mut left_out = 0;
        for row in rows {
            let Ok(row) = serde_json::from_value::<Row>(row) else {
                left_out += 1;
                continue;
            };
            let at = of_call(&row.call, CALL);
            let mut stored = Stored::new(at, json!(row.record()));
            stored.if_absent = true;
            match self.batch(vec![Op::Put(stored)]).await {
                Err(error) if error.code == code::TOO_LARGE => left_out += 1,
                // Filed before, or its chat was removed meanwhile.
                Err(error)
                    if [code::EXISTS, code::GONE, code::OUT_OF_SCOPE].contains(&&*error.code) => {}
                done => done?,
            }
        }
        if left_out > 0 {
            self.host
                .log(&format!("{left_out} calls from before were not kept"));
        }
        Ok(left_out > 0)
    }
}
