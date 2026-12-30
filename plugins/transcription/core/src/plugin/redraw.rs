//! Drawing every transcript's band again, since a stored band is as old as
//! the version that drew it. An app record marks it until it ends, so a later
//! instance starts it over if this one does not get there.

use parlo_plugin_types::{Error, Keep, MessageRef, Owner, Query, code};
use serde_json::Value;

use super::{Asker, Plugin, Shown, TRANSCRIPT, delete, transcript_text};
use crate::host::HostCall;

pub(super) const REDRAW: &str = "redraw";
const PAGE: usize = 50;

/// What it waits for.
pub(super) enum Redraw {
    Page,
    Band {
        message: MessageRef,
        shown: Shown,
        /// The rest of the page, last first.
        rest: Vec<(MessageRef, String)>,
        next: Option<String>,
    },
    Unmarking,
}

impl Plugin {
    pub(super) fn redraw(&mut self) {
        if self.redraw.is_none() {
            self.redraw_page(None);
        }
    }

    fn redraw_page(&mut self, after: Option<String>) {
        self.redraw = Some(Redraw::Page);
        let call = HostCall::StoreList(Query {
            prefix: TRANSCRIPT.to_owned(),
            after,
            limit: Some(PAGE),
            ..Query::default()
        });
        self.call(Asker::Redraw, call);
    }

    pub(super) fn redraw_answered(&mut self, answer: Result<Value, Error>) {
        match (self.redraw.take(), answer) {
            (Some(Redraw::Page), Ok(page)) => match super::page(page) {
                Ok(page) => {
                    let mut rest: Vec<_> = page
                        .records
                        .into_iter()
                        .filter_map(|record| {
                            let Owner::Message(message) = record.at.owner else {
                                return None;
                            };
                            Some((message, transcript_text(record.value)?))
                        })
                        .collect();
                    rest.reverse();
                    self.redraw_next(rest, page.after);
                }
                Err(error) => self.log("the transcripts could not be listed", &error),
            },
            (Some(Redraw::Page), Err(error)) => {
                self.log("the transcripts could not be listed", &error);
            }
            (
                Some(Redraw::Band {
                    message,
                    mut shown,
                    rest,
                    next,
                }),
                answer,
            ) => match answer {
                Err(error) if error.code == code::UNAVAILABLE => {
                    self.log("the bands could not be drawn again", &error);
                }
                Err(error) if error.code == code::TOO_LARGE && shown.shorten() => {
                    self.redraw_band(message, shown, rest, next);
                }
                _ => self.redraw_next(rest, next),
            },
            (Some(Redraw::Unmarking) | None, _) => {}
        }
    }

    fn redraw_next(&mut self, mut rest: Vec<(MessageRef, String)>, next: Option<String>) {
        if let Some((message, text)) = rest.pop() {
            self.redraw_band(message, Shown::whole(text), rest, next);
        } else if next.is_some() {
            self.redraw_page(next);
        } else {
            self.redraw = Some(Redraw::Unmarking);
            let ops = vec![delete(None, REDRAW)];
            self.call(Asker::Redraw, HostCall::StoreBatch(ops));
        }
    }

    fn redraw_band(
        &mut self,
        message: MessageRef,
        shown: Shown,
        rest: Vec<(MessageRef, String)>,
        next: Option<String>,
    ) {
        let call = shown.set(&message, Keep::Stored);
        self.redraw = Some(Redraw::Band {
            message,
            shown,
            rest,
            next,
        });
        self.call(Asker::Redraw, call);
    }
}
