//! What an instance does before anything else: it settles the jobs an
//! earlier one left and, on `ready`, publishes the menus.

use std::collections::{BTreeMap, BTreeSet};

use parlo_plugin_types::{
    Error, Keep, Menu, MessageRef, Op, Owner, Query, ReadyReason, Record, SetTree, Star, Tree,
    UiKey,
};
use serde_json::{Value, json};

use super::jobs::{JOB, Kept};
use super::redraw::REDRAW;
use super::{Asker, Plugin, at, delete, put};
use crate::host::HostCall;
use crate::{text, view};

/// Restarts a job survives. One that ends the instance each time would send
/// the same audio, and cost, for ever.
const MAX_RESUMES: u32 = 2;
const PAGE: usize = 100;
const BATCH: usize = 500;

#[derive(Clone, Copy)]
pub(super) enum Leftovers {
    Drop,
    Resume,
}

impl From<ReadyReason> for Leftovers {
    fn from(reason: ReadyReason) -> Self {
        match reason {
            // It was off: what waited then is not wanted now.
            ReadyReason::Enabled => Self::Drop,
            ReadyReason::Updated | ReadyReason::Restarted => Self::Resume,
        }
    }
}

pub(super) struct Start {
    /// The `ready` delivery, when one caused the start.
    ready: Option<(String, ReadyReason)>,
    leftovers: Leftovers,
    step: Step,
}

/// What the start waits for.
enum Step {
    Listing(Vec<Record>),
    Settling {
        batches: Vec<Vec<Op>>,
        resume: Vec<(MessageRef, Kept)>,
    },
    /// Whether an earlier instance was still drawing the bands again.
    Redraw,
    MessageMenu,
    ChatMenu,
    MarkingRedraw,
}

impl Plugin {
    pub(super) fn start_up(&mut self, ready: Option<(String, ReadyReason)>, leftovers: Leftovers) {
        let start = Start {
            ready,
            leftovers,
            step: Step::Listing(Vec::new()),
        };
        self.start_step(start, list_jobs(None));
    }

    fn start_step(&mut self, start: Start, call: HostCall) {
        self.start = Some(start);
        self.call(Asker::Start, call);
    }

    pub(super) fn start_answered(&mut self, answer: Result<Value, Error>) {
        let Some(mut start) = self.start.take() else {
            return;
        };
        match start.step {
            Step::Listing(mut found) => {
                let page = match answer.and_then(super::page) {
                    Ok(page) => page,
                    Err(error) => {
                        self.leftovers = Some(start.leftovers);
                        return self.start_failed(start.ready, error);
                    }
                };
                found.extend(page.records);
                if page.after.is_some() {
                    start.step = Step::Listing(found);
                    return self.start_step(start, list_jobs(page.after));
                }
                let (batches, resume) = self.settle(found, start.leftovers);
                start.step = Step::Settling { batches, resume };
                self.settle_next(start);
            }
            Step::Settling { .. } => {
                if let Err(error) = answer {
                    self.log("jobs left by an earlier start could not be updated", &error);
                }
                self.settle_next(start);
            }
            Step::Redraw => {
                match answer {
                    Ok(Value::Null) => {}
                    Ok(mark) => self.redraw(serde_json::from_value(mark).ok()),
                    Err(error) => self.log("could not look for unfinished drawing", &error),
                }
                self.publish_menus(start);
            }
            Step::MessageMenu => match answer {
                Ok(_) => {
                    start.step = Step::ChatMenu;
                    let call = menu(view::CHAT_MENU, view::chat_menu());
                    self.start_step(start, call);
                }
                Err(error) => self.start_failed(start.ready, error),
            },
            Step::ChatMenu => match (answer, &start.ready) {
                (Ok(_), Some((_, ReadyReason::Enabled | ReadyReason::Updated))) => {
                    start.step = Step::MarkingRedraw;
                    let ops = vec![put(None, REDRAW, json!(true))];
                    self.start_step(start, HostCall::StoreBatch(ops));
                }
                (Ok(_), _) => {
                    self.adopt(false);
                    self.started(start.ready);
                }
                (Err(error), _) => self.start_failed(start.ready, error),
            },
            Step::MarkingRedraw => match answer {
                Ok(_) => {
                    self.adopt(true);
                    self.started(start.ready);
                }
                Err(error) => self.start_failed(start.ready, error),
            },
        }
    }

    /// What to write about the jobs found, one batch per account at a time,
    /// and which go on.
    fn settle(
        &mut self,
        found: Vec<Record>,
        leftovers: Leftovers,
    ) -> (Vec<Vec<Op>>, Vec<(MessageRef, Kept)>) {
        let mut ops: BTreeMap<String, Vec<Op>> = BTreeMap::new();
        let mut resume = Vec::new();
        for record in found {
            let Owner::Message(message) = record.at.owner else {
                continue;
            };
            // Already this instance's own.
            if record.at.key != JOB || self.jobs.contains_key(&message) {
                continue;
            }
            let kept = match leftovers {
                Leftovers::Resume => serde_json::from_value::<Kept>(record.value).ok(),
                Leftovers::Drop => None,
            };
            let op = match kept {
                Some(mut kept) => {
                    kept.resumed += 1;
                    resume.push((message.clone(), kept));
                    put(Some(&message), JOB, kept.value())
                }
                None => delete(Some(&message), JOB),
            };
            ops.entry(message.account).or_default().push(op);
        }
        let batches = ops
            .into_values()
            .flat_map(|ops| ops.chunks(BATCH).map(<[Op]>::to_vec).collect::<Vec<_>>())
            .collect();
        (batches, resume)
    }

    fn settle_next(&mut self, mut start: Start) {
        let Step::Settling { batches, resume } = &mut start.step else {
            return;
        };
        if let Some(ops) = batches.pop() {
            return self.start_step(start, HostCall::StoreBatch(ops));
        }
        let resume = std::mem::take(resume);
        self.leftovers = None;
        self.go_on(resume);
        match start.ready {
            // These draw every band again anyway.
            Some((_, ReadyReason::Enabled | ReadyReason::Updated)) => self.publish_menus(start),
            _ => {
                start.step = Step::Redraw;
                self.start_step(start, HostCall::StoreGet(at(None, REDRAW)));
            }
        }
    }

    fn go_on(&mut self, resume: Vec<(MessageRef, Kept)>) {
        let mut accounts = BTreeSet::new();
        let mut worn_out = Vec::new();
        for (message, kept) in resume {
            self.last_order = self.last_order.max(kept.order);
            accounts.insert(message.account.clone());
            if kept.resumed > MAX_RESUMES {
                worn_out.push(message.clone());
            }
            self.resume(message, kept);
        }
        for message in worn_out {
            self.fail(message, text::INTERRUPTED.into());
        }
        for account in accounts {
            self.pump(&account);
        }
    }

    fn publish_menus(&mut self, mut start: Start) {
        if start.ready.is_none() {
            return self.started(None);
        }
        start.step = Step::MessageMenu;
        let call = menu(view::MESSAGE_MENU, view::message_menu());
        self.start_step(start, call);
    }

    fn started(&mut self, ready: Option<(String, ReadyReason)>) {
        if let Some((delivery, _)) = ready {
            self.finish(delivery, Ok(()));
        }
        self.advance();
    }

    /// The delivery that needed the start gets the error; the next one tries
    /// again.
    fn start_failed(&mut self, ready: Option<(String, ReadyReason)>, error: Error) {
        let delivery = match ready {
            Some((delivery, _)) => Some(delivery),
            None => self.held.pop_front().map(|held| held.delivery),
        };
        if let Some(delivery) = delivery {
            self.finish(delivery, Err(error));
        }
        self.advance();
    }
}

fn list_jobs(after: Option<String>) -> HostCall {
    HostCall::StoreList(Query {
        prefix: JOB.to_owned(),
        after,
        limit: Some(PAGE),
        ..Query::default()
    })
}

fn menu(anchor: &str, menu: Menu) -> HostCall {
    HostCall::UiSet(SetTree {
        at: None,
        anchor: anchor.to_owned(),
        key: UiKey::Default(Star::Star),
        tree: Some(Tree::Menu(menu)),
        keep: Keep::Stored,
    })
}
