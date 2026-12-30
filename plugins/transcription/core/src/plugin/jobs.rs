//! One transcription each, from the wish to the band.

use parlo_plugin_types::{
    ChatRef, EnsureLocal, Error, Keep, Label, MessageRef, Node, SettingRef, Transcribe, code,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    Asker, Plugin, Shown, TRANSCRIPT, at, band, delete, out_of_reach, put, transcript_text,
};
use crate::host::HostCall;
use crate::{text, view};

pub(super) const JOB: &str = "job";

/// Automatic transcriptions under way at once on one account, so that a
/// burst of voice messages stays clear of the provider's rate limit.
const AT_ONCE: usize = 2;
/// Automatic ones waiting on one account. Past this the oldest is let go: it
/// can still be asked for.
const MAX_WAITING: usize = 64;
const DEFAULT_MODEL: &str = "whisper-1";

pub(super) struct Job {
    pub kept: Kept,
    stage: Stage,
}

impl Job {
    /// Its transcript is being written.
    pub fn is_filing(&self) -> bool {
        matches!(self.stage, Stage::Filing(_))
    }
}

/// The `job` record.
#[derive(Clone, Copy, Serialize, Deserialize)]
pub(super) struct Kept {
    /// Arrival order.
    pub order: u64,
    /// The user asked for it.
    pub manual: bool,
    /// Instances that ended with it unfinished.
    pub resumed: u32,
}

impl Kept {
    pub fn value(self) -> Value {
        json!({ "order": self.order, "manual": self.manual, "resumed": self.resumed })
    }
}

/// What the job waits for, and what it needs afterwards.
enum Stage {
    /// The `job` record; then these deliveries are done.
    Recording(Vec<String>),
    /// Its turn. No call is open.
    Waiting,
    /// Whether the message has a transcript already.
    Filed,
    Switch,
    Provider,
    Model {
        provider: String,
    },
    /// The band that says it is under way.
    Announcing(Asked),
    Audio(Asked),
    Text(Asked),
    Filing(String),
    Showing(Shown, Keep),
    /// A failure: a transcript filed meanwhile by another path wins over it.
    Failing(Label),
    /// The end of the `job` record; then the last change to the band.
    Closing(Last),
}

struct Asked {
    provider: String,
    model: String,
}

enum Last {
    Leave,
    /// Uncovers what was there before.
    Uncover,
    Failed(Label),
}

impl Plugin {
    pub(super) fn take_in(&mut self, message: MessageRef, manual: bool, delivery: String) {
        let Some(job) = self.jobs.get_mut(&message) else {
            self.last_order += 1;
            let kept = Kept {
                order: self.last_order,
                manual,
                resumed: 0,
            };
            return self.record(message, kept, delivery);
        };
        match &mut job.stage {
            Stage::Recording(deliveries) => {
                job.kept.manual |= manual;
                deliveries.push(delivery);
            }
            Stage::Waiting if manual => {
                let kept = Kept { manual, ..job.kept };
                self.record(message, kept, delivery);
            }
            _ => self.finish(delivery, Ok(())),
        }
    }

    fn record(&mut self, message: MessageRef, kept: Kept, delivery: String) {
        let ops = vec![put(Some(&message), JOB, kept.value())];
        let stage = Stage::Recording(vec![delivery]);
        self.jobs.insert(message.clone(), Job { kept, stage });
        self.call(Asker::Job(message), HostCall::StoreBatch(ops));
    }

    /// Takes back a job an earlier instance left. The caller starts it.
    pub(super) fn resume(&mut self, message: MessageRef, kept: Kept) {
        let stage = Stage::Waiting;
        self.jobs.insert(message, Job { kept, stage });
    }

    /// Starts what may start: the requests at once, and of the automatic
    /// ones the oldest, a few at a time. Lets the oldest go when too many
    /// wait.
    pub(super) fn pump(&mut self, account: &str) {
        let mut running = 0;
        let mut asked_for = Vec::new();
        let mut waiting = Vec::new();
        for (message, job) in &self.jobs {
            if message.account != account {
                continue;
            }
            match (&job.stage, job.kept.manual) {
                (Stage::Waiting, true) => asked_for.push(message.clone()),
                (Stage::Waiting, false) => waiting.push((job.kept.order, message.clone())),
                (Stage::Recording(_), _) | (_, true) => {}
                (_, false) => running += 1,
            }
        }
        waiting.sort_unstable();
        let start = AT_ONCE.saturating_sub(running).min(waiting.len());
        let too_many = (waiting.len() - start).saturating_sub(MAX_WAITING);
        for (at, (_, message)) in waiting.into_iter().take(start + too_many).enumerate() {
            if at < start {
                self.look_for_transcript(message, Stage::Filed);
            } else {
                self.close(message, Last::Leave);
            }
        }
        for message in asked_for {
            self.look_for_transcript(message, Stage::Filed);
        }
    }

    pub(super) fn job_answered(&mut self, message: MessageRef, answer: Result<Value, Error>) {
        let Some(job) = self.jobs.get_mut(&message) else {
            return;
        };
        let manual = job.kept.manual;
        // Every way out of here sets the next stage or ends the job.
        let stage = std::mem::replace(&mut job.stage, Stage::Waiting);

        if let Err(error) = &answer
            && out_of_reach(error)
        {
            if let Stage::Recording(deliveries) = stage {
                for delivery in deliveries {
                    self.finish(delivery, Ok(()));
                }
            }
            return self.end(message);
        }

        match stage {
            Stage::Recording(deliveries) => {
                let result = answer.map(drop);
                let recorded = result.is_ok();
                for delivery in deliveries {
                    self.finish(delivery, result.clone());
                }
                if recorded {
                    self.pump(&message.account);
                } else {
                    self.end(message);
                }
            }
            Stage::Waiting => {}
            Stage::Filed => match answer.map(transcript_text) {
                Ok(Some(text)) => self.show(message, Shown::whole(text), Keep::Stored),
                Ok(None) if manual => self.setting(message, view::PROVIDER, None, Stage::Provider),
                Ok(None) => {
                    let chat = ChatRef {
                        account: message.account.clone(),
                        chat: message.chat.clone(),
                    };
                    self.setting(message, view::AUTO, Some(chat), Stage::Switch);
                }
                Err(error) => self.fail(message, text::reason(&error)),
            },
            Stage::Switch => match answer {
                Ok(Value::Bool(true)) => {
                    self.setting(message, view::PROVIDER, None, Stage::Provider);
                }
                Ok(_) => self.close(message, Last::Leave),
                Err(error) => self.fail(message, text::reason(&error)),
            },
            Stage::Provider => match answer {
                Ok(Value::String(provider)) if !provider.is_empty() => {
                    self.setting(message, view::MODEL, None, Stage::Model { provider });
                }
                Ok(_) if manual => self.fail(message, text::NOT_CONFIGURED.into()),
                Ok(_) => self.close(message, Last::Leave),
                Err(error) => self.fail(message, text::reason(&error)),
            },
            Stage::Model { provider } => match answer {
                Ok(value) => {
                    let model = match value.as_str().map(str::trim) {
                        None | Some("") => DEFAULT_MODEL.to_owned(),
                        Some(model) => model.to_owned(),
                    };
                    let call = band(&message, Some(view::under_way()), Keep::Session);
                    self.next(message, Stage::Announcing(Asked { provider, model }), call);
                }
                Err(error) => self.fail(message, text::reason(&error)),
            },
            // The transcript matters more than the notice before it.
            Stage::Announcing(asked) => {
                let call = HostCall::EnsureLocal(EnsureLocal {
                    message: message.clone(),
                    manual,
                });
                self.next(message, Stage::Audio(asked), call);
            }
            Stage::Audio(asked) => match answer.as_ref().map(|value| value["blob"].as_str()) {
                Ok(Some(blob)) => {
                    let call = HostCall::Transcribe(Transcribe {
                        provider: asked.provider.clone(),
                        model: asked.model.clone(),
                        blob: blob.to_owned(),
                        options: None,
                    });
                    self.next(message, Stage::Text(asked), call);
                }
                _ => self.fail(message, text::DOWNLOAD_FAILED.into()),
            },
            Stage::Text(asked) => match answer.as_ref().map(|value| value["text"].as_str()) {
                Ok(Some(text)) if text.trim().is_empty() => {
                    self.fail(message, text::EMPTY.into());
                }
                Ok(Some(text)) => {
                    let text = text.trim().to_owned();
                    let Asked { provider, model } = asked;
                    let value = json!({ "text": text, "provider": provider, "model": model });
                    let ops = vec![put(Some(&message), TRANSCRIPT, value)];
                    self.next(message, Stage::Filing(text), HostCall::StoreBatch(ops));
                }
                Ok(None) => self.fail(message, text::NOT_UNDERSTOOD.into()),
                // Nobody asked for this one, and Settings already says it.
                Err(error) if !manual && error.code == code::PROVIDER_UNKNOWN => {
                    self.close(message, Last::Uncover);
                }
                Err(error) => self.fail(message, text::reason(error)),
            },
            Stage::Filing(text) => {
                let keep = match answer {
                    Ok(_) => Keep::Stored,
                    // Paid for, so shown while it can be.
                    Err(error) => {
                        self.log("a transcript could not be filed", &error);
                        Keep::Session
                    }
                };
                self.show(message, Shown::whole(text), keep);
            }
            Stage::Showing(mut shown, keep) => match answer {
                Err(error) if error.code == code::TOO_LARGE && shown.shorten() => {
                    self.show(message, shown, keep);
                }
                Err(error) => {
                    self.log("a transcript could not be shown", &error);
                    self.close(message, Last::Uncover);
                }
                Ok(_) => self.close(message, Last::Leave),
            },
            Stage::Failing(reason) => match answer.ok().and_then(transcript_text) {
                Some(text) => self.show(message, Shown::whole(text), Keep::Stored),
                None => self.close(message, Last::Failed(reason)),
            },
            Stage::Closing(last) => {
                let tree: Option<Option<Node>> = match last {
                    Last::Leave => None,
                    Last::Uncover => Some(None),
                    Last::Failed(reason) => Some(Some(view::failed(reason))),
                };
                // Not waited for: "Try again" may come as soon as it is drawn,
                // and by then this job must be over.
                if let Some(tree) = tree {
                    self.call_and_forget(band(&message, tree, Keep::Session));
                }
                self.end(message);
            }
        }
    }

    pub(super) fn fail(&mut self, message: MessageRef, reason: Label) {
        self.look_for_transcript(message, Stage::Failing(reason));
    }

    fn look_for_transcript(&mut self, message: MessageRef, stage: Stage) {
        let call = HostCall::StoreGet(at(Some(&message), TRANSCRIPT));
        self.next(message, stage, call);
    }

    fn setting(&mut self, message: MessageRef, key: &str, chat: Option<ChatRef>, stage: Stage) {
        let key = key.to_owned();
        let call = HostCall::StoreSetting(SettingRef { key, chat });
        self.next(message, stage, call);
    }

    fn show(&mut self, message: MessageRef, shown: Shown, keep: Keep) {
        let call = shown.set(&message, keep);
        self.next(message, Stage::Showing(shown, keep), call);
    }

    fn close(&mut self, message: MessageRef, last: Last) {
        let ops = vec![delete(Some(&message), JOB)];
        self.next(message, Stage::Closing(last), HostCall::StoreBatch(ops));
    }

    fn next(&mut self, message: MessageRef, stage: Stage, call: HostCall) {
        if let Some(job) = self.jobs.get_mut(&message) {
            job.stage = stage;
            self.call(Asker::Job(message), call);
        }
    }

    /// Forgets the job and gives its place to the next.
    fn end(&mut self, message: MessageRef) {
        self.jobs.remove(&message);
        self.pump(&message.account);
    }
}
