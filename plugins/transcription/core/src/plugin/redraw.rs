//! Going over every transcript after an update: a stored band is as old as the
//! version that drew it, and a transcript an earlier version filed is not
//! shared with other plugins. An app record marks it until it ends, so a later
//! instance starts it over if this one does not get there.
//!
//! A transcript is shared by writing it again as the page has it, and that
//! must not undo what happened since the page was asked for. One that is
//! deleted does not come back: the write asks for a record that is there. One
//! that another path files is left alone, whatever the page says
//! ([`Redraw::stale`]); if the page's own write of it is under way, the other
//! one waits for its answer, and so comes after ([`Redraw::held`]). Nothing
//! else writes them: there is one instance of a plugin.

use std::collections::BTreeSet;

use parlo_plugin_types::{Accounts, Error, Keep, MessageRef, Op, Owner, Query, Record, code};
use serde_json::{Value, json};

use super::{
    Asker, Plugin, SHARED, Shown, TRANSCRIPT, at, delete, filed, out_of_reach, put, transcript_text,
};
use crate::host::HostCall;

/// The mark: the accounts still to see, or `true` for all there are.
pub(super) const REDRAW: &str = "redraw";
const PAGE: usize = 50;

pub(super) struct Redraw {
    step: Step,
    /// The account under way.
    account: String,
    /// Those after it, last first.
    accounts: Vec<String>,
    /// Those for a later start: not open now, or something in them failed that
    /// may pass.
    left: BTreeSet<String>,
    /// The rest of the page, last first.
    rows: Vec<Row>,
    next: Option<String>,
    /// Messages whose transcript is no longer what the page says.
    stale: BTreeSet<MessageRef>,
    /// Transcripts of other paths that wait for the call under way.
    held: Vec<(Asker, HostCall)>,
}

/// What it waits for.
enum Step {
    /// Which accounts are open, of these or of all.
    Accounts(Option<BTreeSet<String>>),
    Page,
    /// All of the page that was not shared.
    Sharing,
    /// The page was refused whole, so its records go one by one: this row.
    SharingOne(usize),
    Band {
        message: MessageRef,
        shown: Shown,
    },
    Marking,
}

struct Row {
    message: MessageRef,
    value: Value,
    shared: bool,
}

impl Row {
    fn of(record: Record) -> Option<Self> {
        let Owner::Message(message) = record.at.owner else {
            return None;
        };
        record.value["text"].is_string().then_some(Self {
            message,
            value: record.value,
            shared: record.share.is_some(),
        })
    }

    fn share(&self) -> Op {
        Op::Put(Record {
            share: Some(SHARED.to_owned()),
            if_present: true,
            ..Record::new(at(Some(&self.message), TRANSCRIPT), self.value.clone())
        })
    }
}

impl Redraw {
    fn is_to_share(&self, row: &Row) -> bool {
        !row.shared && !self.stale.contains(&row.message)
    }

    /// Whether the call under way puts this message's transcript somewhere.
    fn is_writing(&self, message: &MessageRef) -> bool {
        match &self.step {
            Step::Sharing => self
                .rows
                .iter()
                .any(|row| !row.shared && row.message == *message),
            Step::SharingOne(row) => self.rows[*row].message == *message,
            Step::Band { message: drawn, .. } => drawn == message,
            Step::Accounts(_) | Step::Page | Step::Marking => false,
        }
    }
}

impl Plugin {
    /// Goes over these accounts, or over all.
    pub(super) fn redraw(&mut self, accounts: Option<BTreeSet<String>>) {
        if self.redraw.is_some() {
            return;
        }
        let redraw = Redraw {
            step: Step::Marking,
            account: String::new(),
            accounts: Vec::new(),
            left: BTreeSet::new(),
            rows: Vec::new(),
            next: None,
            stale: BTreeSet::new(),
            held: Vec::new(),
        };
        self.redraw_step(redraw, Step::Accounts(accounts), HostCall::Accounts);
    }

    /// Another path files transcripts. Whether it has to wait for the call
    /// under way.
    pub(super) fn redraw_meets(&mut self, ops: &[Op]) -> bool {
        let Some(redraw) = &mut self.redraw else {
            return false;
        };
        let mut waits = false;
        for message in filed(ops) {
            waits |= redraw.is_writing(message);
            redraw.stale.insert(message.clone());
        }
        waits
    }

    pub(super) fn redraw_holds(&mut self, asker: Asker, call: HostCall) {
        match &mut self.redraw {
            Some(redraw) => redraw.held.push((asker, call)),
            None => self.send(asker, call),
        }
    }

    fn redraw_step(&mut self, mut redraw: Redraw, step: Step, call: HostCall) {
        redraw.step = step;
        self.redraw = Some(redraw);
        self.call(Asker::Redraw, call);
    }

    pub(super) fn redraw_answered(&mut self, answer: Result<Value, Error>) {
        let Some(mut redraw) = self.redraw.take() else {
            return;
        };
        for (asker, call) in std::mem::take(&mut redraw.held) {
            self.send(asker, call);
        }
        match (std::mem::replace(&mut redraw.step, Step::Marking), answer) {
            (Step::Accounts(wanted), Ok(accounts)) => {
                let accounts = serde_json::from_value(accounts)
                    .map_or_else(|_| Vec::new(), |Accounts { accounts }| accounts);
                let wants = |id: &String| wanted.as_ref().is_none_or(|all| all.contains(id));
                for account in accounts.into_iter().filter(|known| wants(&known.account)) {
                    if account.open {
                        redraw.accounts.push(account.account);
                    } else {
                        redraw.left.insert(account.account);
                    }
                }
                // None can be seen yet, so the mark stays as it is. Without
                // any, Parlo does not know its accounts yet.
                let none_known = wanted.is_none() && redraw.left.is_empty();
                if redraw.accounts.is_empty() && (none_known || !redraw.left.is_empty()) {
                    return;
                }
                self.redraw_account(redraw);
            }
            (Step::Accounts(_), Err(error)) => {
                self.log("the accounts could not be listed", &error);
            }
            (Step::Page, answer) => match answer.and_then(super::page) {
                Ok(page) => {
                    redraw.rows = page.records.into_iter().filter_map(Row::of).collect();
                    redraw.rows.reverse();
                    redraw.next = page.after;
                    self.redraw_share(redraw);
                }
                Err(error) => {
                    self.redraw_failed(&mut redraw, "the transcripts could not be listed", &error);
                    self.redraw_account(redraw);
                }
            },
            (Step::Sharing, Err(error)) => {
                self.redraw_failed(&mut redraw, "a page could not be shared", &error);
                if is_about_one(&error) {
                    let all = redraw.rows.len();
                    self.redraw_share_one(redraw, all);
                } else {
                    self.redraw_next(redraw);
                }
            }
            (Step::SharingOne(row), Ok(_)) => self.redraw_share_one(redraw, row),
            (Step::SharingOne(row), Err(error)) => {
                if out_of_reach(&error) {
                    let gone = redraw.rows[row].message.clone();
                    redraw.stale.insert(gone);
                } else {
                    self.redraw_failed(&mut redraw, "a transcript could not be shared", &error);
                }
                if is_about_one(&error) {
                    self.redraw_share_one(redraw, row);
                } else {
                    self.redraw_next(redraw);
                }
            }
            (Step::Band { message, mut shown }, Err(error)) => match error.code.as_str() {
                code::UNAVAILABLE => {
                    self.redraw_failed(&mut redraw, "the bands could not be drawn again", &error);
                    self.redraw_account(redraw);
                }
                code::TOO_LARGE if shown.shorten() => self.redraw_band(redraw, message, shown),
                _ => self.redraw_next(redraw),
            },
            (Step::Sharing | Step::Band { .. }, Ok(_)) => self.redraw_next(redraw),
            (Step::Marking, _) => {}
        }
    }

    /// What may pass is tried again at a later start.
    fn redraw_failed(&mut self, redraw: &mut Redraw, what: &str, error: &Error) {
        self.log(what, error);
        if error.retryable || error.code == code::UNAVAILABLE {
            redraw.left.insert(redraw.account.clone());
        }
    }

    fn redraw_account(&mut self, mut redraw: Redraw) {
        let Some(account) = redraw.accounts.pop() else {
            let op = if redraw.left.is_empty() {
                delete(None, REDRAW)
            } else {
                put(None, REDRAW, json!(redraw.left))
            };
            return self.redraw_step(redraw, Step::Marking, HostCall::StoreBatch(vec![op]));
        };
        redraw.account = account;
        redraw.next = None;
        self.redraw_page(redraw);
    }

    fn redraw_page(&mut self, mut redraw: Redraw) {
        // The page may miss what is being filed as it is read.
        let filing = self.jobs.iter().filter(|(_, job)| job.is_filing());
        redraw.stale = filing.map(|(message, _)| message.clone()).collect();
        let call = HostCall::StoreList(Query {
            account: Some(redraw.account.clone()),
            prefix: TRANSCRIPT.to_owned(),
            after: redraw.next.take(),
            limit: Some(PAGE),
            ..Query::default()
        });
        self.redraw_step(redraw, Step::Page, call);
    }

    fn redraw_share(&mut self, redraw: Redraw) {
        let rows = redraw.rows.iter().filter(|row| redraw.is_to_share(row));
        let ops: Vec<Op> = rows.map(Row::share).collect();
        if ops.is_empty() {
            return self.redraw_next(redraw);
        }
        self.redraw_step(redraw, Step::Sharing, HostCall::StoreBatch(ops));
    }

    /// Shares the next of the page before the row `end`.
    fn redraw_share_one(&mut self, redraw: Redraw, end: usize) {
        let mut rows = redraw.rows[..end].iter();
        let Some(row) = rows.rposition(|row| redraw.is_to_share(row)) else {
            return self.redraw_next(redraw);
        };
        let ops = vec![redraw.rows[row].share()];
        self.redraw_step(redraw, Step::SharingOne(row), HostCall::StoreBatch(ops));
    }

    fn redraw_next(&mut self, mut redraw: Redraw) {
        while let Some(row) = redraw.rows.pop() {
            // Whoever filed another one draws it.
            if !redraw.stale.contains(&row.message)
                && let Some(text) = transcript_text(row.value)
            {
                return self.redraw_band(redraw, row.message, Shown::whole(text));
            }
        }
        if redraw.next.is_some() {
            self.redraw_page(redraw);
        } else {
            self.redraw_account(redraw);
        }
    }

    fn redraw_band(&mut self, redraw: Redraw, message: MessageRef, shown: Shown) {
        let call = shown.set(&message, Keep::Stored);
        self.redraw_step(redraw, Step::Band { message, shown }, call);
    }
}

/// Whether a batch may have been refused over one of its records.
fn is_about_one(error: &Error) -> bool {
    out_of_reach(error) || matches!(error.code.as_str(), code::INVALID_PARAMS | code::TOO_LARGE)
}
