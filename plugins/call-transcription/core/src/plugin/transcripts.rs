//! From a recording to its transcript, one part after the other.

use parlo_plugin_types::{
    CallRef, Error, Keep, Label, NewBlob, Transcribe, Transcript, Tree, UiKey, code,
};
use serde_json::json;

use super::{BAND, Job, Plugin, Work, chat_of, whole};
use crate::host::{Host, HostCall, Source};
use crate::ogg_opus::{Broken, Cutter};
use crate::{DEFAULT_MODEL, PART_SECONDS, Parts, State, TIMEOUT_MS, store, texts, view};

/// Why a transcription ended without a transcript.
enum Stop {
    Failed(Label),
    /// The call is up after all: what comes of it is the recording's to say.
    Recorded,
}

impl From<Broken> for Stop {
    fn from(broken: Broken) -> Self {
        Self::Failed(broken.0.into())
    }
}

impl<H: Host> Plugin<H> {
    /// The user's click, after a failure or for a call that was only recorded.
    pub(super) async fn retry(&self, at: CallRef) -> Result<Vec<Work<H>>, Error> {
        let Some(mut record) = self.record(&at).await? else {
            return Ok(Vec::new());
        };
        if record.state.is_unfinished() || !self.transcribes().await? {
            return Ok(Vec::new());
        }
        let meta = self.meta_of(&at, &record).await;
        // A record from before the plugin does not say how long it is.
        record.seconds = record.seconds.or(meta.duration);
        record.state = State::Transcribing;
        record.error = None;
        let mut job = Job {
            at,
            record,
            meta,
            kept: true,
        };
        self.save(&mut job).await;
        self.show_under_way(&job).await;
        Ok(vec![Work::Transcribe(Box::new(job))])
    }

    pub(super) async fn transcribe(&self, mut job: Job) {
        if !self.running.borrow_mut().insert(job.at.clone()) {
            return;
        }
        // Turned off since it was cut off.
        if self.after_recording().await == State::Recorded {
            job.record.state = State::Recorded;
            self.settle_on(&mut job).await;
        } else {
            self.show_under_way(&job).await;
            let _turn = self.transcribing.turn().await;
            let sent = self.send(&mut job).await;
            if !matches!(sent, Err(Stop::Recorded)) {
                self.file(&mut job, sent).await;
            }
        }
        self.running.borrow_mut().remove(&job.at);
    }

    async fn show_under_way(&self, job: &Job) {
        if !job.kept {
            return;
        }
        let key = UiKey::Call(job.at.clone());
        let tree = Some(Tree::Band(view::under_way()));
        let set = self.set_tree(BAND, key, tree, Keep::Session);
        if let Err(error) = super::unless_gone(set.await) {
            self.failed("a band", &error);
        }
    }

    /// Writes the transcript beside the recording, then what became of it.
    async fn file(&self, job: &mut Job, sent: Result<(), Stop>) {
        let failure = match sent {
            Ok(()) => {
                let text = job.record.parts.as_ref().map(Parts::joined);
                let text = text.unwrap_or_default();
                if job.meta.contact.is_none() {
                    job.meta.contact = self.chat_name(&chat_of(&job.at)).await;
                }
                job.meta.duration = job.record.seconds;
                let markdown = store::transcript(&job.meta, &text, &self.zone().await);
                let path = store::transcript_path(&job.record.stem);
                match self.write(&job.record.root, path, markdown).await {
                    Ok(()) => {
                        job.record.text = Some(text);
                        job.record.parts = None;
                        None
                    }
                    Err(error) => {
                        self.failed("a transcript to save", &error);
                        Some(texts::NOT_SAVED.into())
                    }
                }
            }
            Err(Stop::Failed(reason)) => Some(reason),
            Err(Stop::Recorded) => return,
        };
        job.record.state = match failure {
            None => State::Done,
            Some(_) => State::Failed,
        };
        job.record.error = failure;
        self.settle_on(job).await;
    }

    /// Has every part transcribed that was not yet.
    async fn send(&self, job: &mut Job) -> Result<(), Stop> {
        let setting = async |key| {
            let value = self.setting::<String>(key).await.map_err(|error| {
                self.failed("a setting", &error);
                Stop::Failed(texts::reason(&error))
            })?;
            Ok::<_, Stop>(value.unwrap_or_default().trim().to_owned())
        };
        let provider = setting("provider").await?;
        if provider.is_empty() {
            return Err(Stop::Failed(texts::NO_PROVIDER.into()));
        }
        let mut model = setting("model").await?;
        if model.is_empty() {
            DEFAULT_MODEL.clone_into(&mut model);
        }
        let parts = job.record.parts.take();
        let parts = parts.filter(|parts| parts.provider == provider && parts.model == model);
        job.record.parts = Some(parts.unwrap_or(Parts {
            provider,
            model,
            texts: Vec::new(),
        }));

        let files = job.record.audio.clone();
        if files.is_empty() {
            return Err(Stop::Failed(texts::NO_RECORDING.into()));
        }
        let one_part = files.len() == 1
            && job
                .record
                .seconds
                .is_some_and(|seconds| seconds <= PART_SECONDS);
        let mut number = 0;
        for path in files {
            let file = match self.open(&job.record.root, &path).await {
                Ok(file) => file,
                Err(error) => {
                    self.failed("a recording to send", &error);
                    let reason = match error.code.as_str() {
                        code::NOT_FOUND | code::OUT_OF_SCOPE => texts::NO_RECORDING,
                        _ => texts::NOT_READ,
                    };
                    return Err(Stop::Failed(reason.into()));
                }
            };
            if one_part {
                return self.ask(job, 0, async || Ok(file.blob)).await;
            }
            let unread = || Stop::Failed(texts::NOT_READ.into());
            let source = self.host.read(whole(file.blob)).await;
            let mut source = source.map_err(|_| unread())?;
            let mut cutter = Cutter::new(PART_SECONDS);
            let mut size = 0;
            while let Some(bytes) = source.next().await {
                size += bytes.len() as u64;
                cutter.push(&bytes);
                while let Some(part) = cutter.part()? {
                    self.ask(job, number, || self.blob(part)).await?;
                    number += 1;
                }
            }
            // It stopped in the middle, which is no short recording.
            if size < file.size {
                return Err(unread());
            }
            if let Some(part) = cutter.finish()? {
                self.ask(job, number, || self.blob(part)).await?;
                number += 1;
            }
        }
        Ok(())
    }

    async fn blob(&self, part: Vec<u8>) -> Result<String, Error> {
        let named = NewBlob {
            name: Some("call.ogg".to_owned()),
            mime: Some("audio/ogg".to_owned()),
        };
        Ok(self.host.blob(named, part).await?.blob)
    }

    /// Has one part transcribed, unless it was, and keeps its text.
    async fn ask(
        &self,
        job: &mut Job,
        number: usize,
        blob: impl AsyncFnOnce() -> Result<String, Error>,
    ) -> Result<(), Stop> {
        let Some(parts) = job.record.parts.as_mut() else {
            return Ok(());
        };
        if number < parts.texts.len() {
            return Ok(());
        }
        let answer = async {
            self.call::<Transcript>(HostCall::Transcribe(Transcribe {
                provider: parts.provider.clone(),
                model: parts.model.clone(),
                blob: blob().await?,
                options: Some(json!({ "timeout-ms": TIMEOUT_MS })),
            }))
            .await
        };
        let answer = answer.await;
        if self.active.borrow().contains(&job.at) {
            return Err(Stop::Recorded);
        }
        let answer = match answer {
            // Nobody speaks in that part, which is no failure.
            Err(error) if is_empty(&error) => Ok(Transcript {
                text: String::new(),
            }),
            answer => answer,
        };
        match answer {
            Ok(Transcript { text }) => {
                parts.texts.push(text);
                self.keep(job).await;
                Ok(())
            }
            Err(error) => {
                self.failed("a transcription", &error);
                Err(Stop::Failed(texts::reason(&error)))
            }
        }
    }
}

fn is_empty(error: &Error) -> bool {
    let detail = error.detail.as_ref();
    detail.is_some_and(|detail| detail["empty"] == true)
}
