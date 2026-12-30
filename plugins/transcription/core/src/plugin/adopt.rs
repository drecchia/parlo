//! Files the transcripts Parlo kept while this was a part of it, where there is
//! none newer. An instance that ends in the middle leaves nothing to undo: the
//! next `ready` starts over, until Parlo has none left.

use std::collections::BTreeSet;

use parlo_plugin_types::{
    Error, FinishLegacy, LegacyRows, MessageRef, Op, Owner, Query, ReadLegacy, code,
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::redraw::REDRAW;
use super::{Asker, Plugin, TRANSCRIPT, at, page, put};
use crate::host::HostCall;

const ITEM: &str = "transcription.messages";

pub(super) struct Adopt {
    step: Step,
    /// The bands are drawn again in any case.
    redraw: bool,
    /// There were transcripts here before, so each message is looked at.
    any: bool,
    /// Transcripts that jobs filed meanwhile.
    newer: BTreeSet<MessageRef>,
    /// Something could not be read or kept.
    skipped: bool,
}

/// What it waits for.
enum Step {
    Any,
    Page,
    /// Which messages of the page have a transcript.
    Looking {
        at: Row,
        /// The rest of the page.
        rest: Vec<Row>,
        absent: Vec<Row>,
        cursor: Option<String>,
    },
    Filing {
        page: Vec<Row>,
        cursor: Option<String>,
    },
    /// The page was refused whole, so its records go one by one.
    One {
        rest: Vec<Row>,
        cursor: Option<String>,
    },
    MarkingRedraw,
    Finishing,
}

#[derive(Clone, Deserialize)]
struct Row {
    message: MessageRef,
    text: String,
    /// The kind of provider: it had no other name then.
    provider: String,
    model: String,
}

impl Row {
    fn record(&self) -> Op {
        let value = json!({ "text": self.text, "provider": self.provider, "model": self.model });
        put(Some(&self.message), TRANSCRIPT, value)
    }
}

impl Plugin {
    /// The bands are drawn once the old transcripts are among the records.
    pub(super) fn adopt(&mut self, redraw: bool) {
        if let Some(adopt) = &mut self.adopt {
            adopt.redraw |= redraw;
            return;
        }
        self.adopt = Some(Adopt {
            step: Step::Any,
            redraw,
            any: true,
            newer: BTreeSet::new(),
            skipped: false,
        });
        let call = HostCall::StoreList(Query {
            prefix: TRANSCRIPT.to_owned(),
            limit: Some(1),
            ..Query::default()
        });
        self.call(Asker::Adopt, call);
    }

    /// What a job files stays.
    pub(super) fn filed_meanwhile(&mut self, ops: &[Op]) {
        let Some(adopt) = &mut self.adopt else {
            return;
        };
        for op in ops {
            if let Op::Put(record) = op
                && record.at.key == TRANSCRIPT
                && let Owner::Message(message) = &record.at.owner
            {
                adopt.newer.insert(message.clone());
            }
        }
    }

    fn adopt_step(&mut self, mut adopt: Adopt, step: Step, call: HostCall) {
        adopt.step = step;
        self.adopt = Some(adopt);
        self.call(Asker::Adopt, call);
    }

    pub(super) fn adopt_answered(&mut self, answer: Result<Value, Error>) {
        let Some(mut adopt) = self.adopt.take() else {
            return;
        };
        match (std::mem::replace(&mut adopt.step, Step::Page), answer) {
            (Step::Any, Ok(records)) => {
                adopt.any = page(records).map_or(true, |page| !page.records.is_empty());
                self.read_old(adopt, None);
            }
            (Step::Page, Ok(rows)) => {
                let Ok(LegacyRows { rows, cursor }) = serde_json::from_value(rows) else {
                    let error = Error::new(code::FAILED, "rows that could not be read");
                    return self.adopt_stopped(&adopt, &error);
                };
                let all = rows.len();
                let rows: Vec<Row> = rows
                    .into_iter()
                    .filter_map(|row| serde_json::from_value(row).ok())
                    .collect();
                adopt.skipped |= rows.len() < all;
                if adopt.any {
                    self.adopt_look(adopt, rows, Vec::new(), cursor);
                } else {
                    self.adopt_file(adopt, rows, cursor);
                }
            }
            // Nothing is left, or there never was anything.
            (Step::Page, Err(error)) if error.code == code::CAPABILITY_DENIED => {
                if adopt.redraw {
                    self.redraw();
                }
            }
            (
                Step::Looking {
                    at,
                    rest,
                    mut absent,
                    cursor,
                },
                Ok(kept),
            ) => {
                if kept.is_null() {
                    absent.push(at);
                }
                self.adopt_look(adopt, rest, absent, cursor);
            }
            (Step::Filing { cursor, .. }, Ok(_)) => self.read_on(adopt, cursor),
            (Step::Filing { page, cursor }, Err(error)) if !error.retryable => {
                self.adopt_one(adopt, page, cursor);
            }
            (Step::One { rest, cursor }, Ok(_)) => self.adopt_one(adopt, rest, cursor),
            (Step::One { rest, cursor }, Err(error)) if error.code == code::GONE => {
                self.adopt_one(adopt, rest, cursor);
            }
            // There is no room for it, or it is not to be seen any more.
            (Step::One { rest, cursor }, Err(error))
                if matches!(error.code.as_str(), code::OUT_OF_SCOPE | code::TOO_LARGE) =>
            {
                adopt.skipped = true;
                self.adopt_one(adopt, rest, cursor);
            }
            (Step::MarkingRedraw, Ok(_)) => {
                let skipped = adopt.skipped;
                let call = HostCall::LegacyFinish(FinishLegacy { skipped });
                self.adopt_step(adopt, Step::Finishing, call);
            }
            (Step::Finishing, Ok(_)) => self.redraw(),
            (_, Err(error)) => self.adopt_stopped(&adopt, &error),
        }
    }

    fn read_old(&mut self, adopt: Adopt, cursor: Option<String>) {
        let item = ITEM.to_owned();
        let call = HostCall::LegacyRead(ReadLegacy { item, cursor });
        self.adopt_step(adopt, Step::Page, call);
    }

    fn adopt_look(
        &mut self,
        adopt: Adopt,
        mut rest: Vec<Row>,
        absent: Vec<Row>,
        cursor: Option<String>,
    ) {
        let Some(next) = rest.pop() else {
            return self.adopt_file(adopt, absent, cursor);
        };
        let call = HostCall::StoreGet(at(Some(&next.message), TRANSCRIPT));
        let step = Step::Looking {
            at: next,
            rest,
            absent,
            cursor,
        };
        self.adopt_step(adopt, step, call);
    }

    /// A job may have filed one since it was looked for. What one files after
    /// this call replaces the old.
    fn adopt_file(&mut self, adopt: Adopt, mut page: Vec<Row>, cursor: Option<String>) {
        page.retain(|row| !adopt.newer.contains(&row.message));
        if page.is_empty() {
            return self.read_on(adopt, cursor);
        }
        let ops = page.iter().map(Row::record).collect();
        let step = Step::Filing { page, cursor };
        self.adopt_step(adopt, step, HostCall::StoreBatch(ops));
    }

    fn adopt_one(&mut self, adopt: Adopt, mut rest: Vec<Row>, cursor: Option<String>) {
        while let Some(row) = rest.pop() {
            if !adopt.newer.contains(&row.message) {
                let step = Step::One { rest, cursor };
                let ops = vec![row.record()];
                return self.adopt_step(adopt, step, HostCall::StoreBatch(ops));
            }
        }
        self.read_on(adopt, cursor);
    }

    fn read_on(&mut self, adopt: Adopt, cursor: Option<String>) {
        if cursor.is_some() {
            return self.read_old(adopt, cursor);
        }
        // Before Parlo forgets them: an instance that ends right after still
        // leaves the drawing to the next.
        let ops = vec![put(None, REDRAW, json!(true))];
        self.adopt_step(adopt, Step::MarkingRedraw, HostCall::StoreBatch(ops));
    }

    /// The next `ready` tries again.
    fn adopt_stopped(&mut self, adopt: &Adopt, error: &Error) {
        self.log("the transcripts from before could not all be filed", error);
        if adopt.redraw {
            self.redraw();
        }
    }
}
