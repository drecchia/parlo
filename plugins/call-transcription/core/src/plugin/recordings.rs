//! From the call that connects to the recording that is closed, also one that
//! a crash or a quit cut off.

use std::collections::BTreeSet;

use parlo_plugin_types::{
    CallAudio, CallChanged, CallRef, CreateFile, Error, Frames, Keep, Label, Op, Record as Stored,
    Tree, UiKey, code, draft,
};
use serde_json::{Value, json};

use super::{CALL, Job, PAUSED, Plugin, Work, chat_of, of_call, read, whole};
use crate::host::{Host, HostCall, Sink, Source};
use crate::ogg_opus::{Length, Recorder};
use crate::store::{self, Meta};
use crate::{Channels, Record, State, texts, view};

/// A call that is being recorded.
pub struct Session<H: Host> {
    job: Job,
    recorder: Recorder,
    sound: H::Source,
    file: H::Sink,
}

/// Why a call is not recorded: the code for the log, and the reason for the
/// user, if there is something to tell.
struct NotRecorded(String, Option<Label>);

impl From<Error> for NotRecorded {
    fn from(error: Error) -> Self {
        let reason = texts::reason(&error);
        Self(error.code, Some(reason))
    }
}

impl<H: Host> Plugin<H> {
    /// A call is up, or this instance is a new one and it still is.
    pub(super) async fn begin(&self, at: CallRef, changed: &CallChanged) -> Vec<Work<H>> {
        if !self.active.borrow_mut().insert(at.clone()) {
            return Vec::new();
        }
        match self.start(&at, changed).await {
            Ok(session) => vec![Work::Record(Box::new(session))],
            Err(NotRecorded(code, reason)) => {
                self.active.borrow_mut().remove(&at);
                self.host
                    .log(&format!("a call could not be recorded: {code}"));
                if let Some(reason) = reason {
                    self.toast(reason).await;
                }
                Vec::new()
            }
        }
    }

    async fn start(&self, at: &CallRef, changed: &CallChanged) -> Result<Session<H>, NotRecorded> {
        // Before anything that lasts: a call that ended leaves no trace.
        let sound = CallAudio {
            account: at.account.clone(),
            call: at.call.clone(),
        };
        let sound = match self.host.sound(sound).await {
            // `ended` comes for it.
            Err(error) if error.code == code::GONE => return Err(NotRecorded(error.code, None)),
            sound => sound?,
        };
        let channels: Option<String> = self.setting("channels").await?;
        let channels = Channels::read(&channels.unwrap_or_default());
        let recorder = Recorder::new(channels)
            .map_err(|error| NotRecorded(code::FAILED.to_owned(), Some(error.0.into())))?;

        let mut job = match self.record(at).await? {
            // An instance before this one began it.
            Some(record) => {
                let number = record.audio.len() + 1;
                let meta = self.meta_of(at, &record).await;
                let mut job = Job {
                    at: at.clone(),
                    record,
                    meta,
                    kept: true,
                };
                let next = store::audio_path(&job.record.stem, number);
                job.record.audio.push(next);
                job
            }
            None => self.new_call(at, changed).await?,
        };
        job.record.state = State::Recording;
        job.record.seconds = None;
        job.record.error = None;
        job.record.text = None;
        let stored = Stored::new(of_call(at, CALL), json!(job.record));
        if let Err(error) = self.batch(vec![Op::Put(stored)]).await {
            // Its `.json` still has it picked up after a crash.
            self.failed("a record", &error);
            job.kept = false;
        }
        let file = self.host.create(CreateFile {
            root: job.record.root.clone(),
            path: job.record.audio.last().cloned().unwrap_or_default(),
        });
        job.meta.state = State::Recording;
        job.meta.duration = None;
        job.meta.error = None;
        self.write_meta(&job.record, &job.meta).await;

        let paused = HostCall::StoreGet(of_call(at, PAUSED));
        let paused = self.call::<Value>(paused).await? == true;
        if paused {
            self.hand_over(at, true).await?;
        }
        self.show_recording(at, Some(paused)).await;
        Ok(Session {
            job,
            recorder,
            sound,
            file,
        })
    }

    async fn new_call(&self, at: &CallRef, changed: &CallChanged) -> Result<Job, NotRecorded> {
        let folders = self.folders().await?;
        let folder = folders.into_iter().find(|folder| folder.writable);
        let Some(folder) = folder else {
            let reason = Some(texts::NO_FOLDER.into());
            return Err(NotRecorded(code::NOT_FOUND.to_owned(), reason));
        };
        let began = changed.began_at.div_euclid(1_000);
        let zone = self.zone().await;
        let stem = store::stem(&at.account, &at.chat, &at.call, began, &zone);
        // Its record may have gone with its chat, and its files are still here.
        let mut audio = Vec::new();
        loop {
            audio.push(store::audio_path(&stem, audio.len() + 1));
            let last = audio.last().map(String::as_str).unwrap_or_default();
            match self.open(&folder.root, last).await {
                Ok(_) => {}
                Err(error) if error.code == code::NOT_FOUND => break,
                Err(error) => return Err(error.into()),
            }
        }
        let mut meta = Meta::new(&at.chat, &at.call, began, changed.from_me);
        meta.video = changed.video;
        meta.group = changed.group;
        meta.contact = self.chat_name(&chat_of(at)).await;
        Ok(Job {
            at: at.clone(),
            record: Record {
                began,
                from_me: changed.from_me,
                state: State::Recording,
                root: folder.root,
                stem,
                audio,
                seconds: None,
                text: None,
                error: None,
                parts: None,
                undrawn: false,
            },
            meta,
            kept: true,
        })
    }

    /// Records until the call ends, then closes the recording.
    pub(super) async fn record_call(&self, session: Session<H>) -> Vec<Work<H>> {
        let Session {
            mut job,
            recorder,
            sound,
            file,
        } = session;
        let at = job.at.clone();
        let heard = listen(recorder, sound, file).await;
        self.show_recording(&at, None).await;
        let (seconds, failure) = match heard {
            Ok(seconds) => (Some(seconds), None),
            Err(error) => {
                self.failed("a recording", &error);
                self.toast(texts::NOT_WRITTEN.into()).await;
                (None, Some(texts::NOT_WRITTEN))
            }
        };
        let work = self.close(&mut job, seconds, failure).await;
        self.active.borrow_mut().remove(&at);
        work
    }

    /// The call ended. The instance that records it notices by itself; this is
    /// for one that began after it.
    pub(super) async fn over(&self, at: CallRef) -> Result<Vec<Work<H>>, Error> {
        if self.active.borrow().contains(&at) {
            return Ok(Vec::new());
        }
        match self.record(&at).await? {
            Some(record) if record.state == State::Recording => {
                let meta = self.meta_of(&at, &record).await;
                let mut job = Job {
                    at,
                    record,
                    meta,
                    kept: true,
                };
                self.show_recording(&job.at, None).await;
                Ok(self.close(&mut job, None, None).await)
            }
            _ => Ok(Vec::new()),
        }
    }

    /// Says how long a recording is and whether it goes to the provider.
    /// `last` is the length of its last file, when that is known.
    async fn close(&self, job: &mut Job, last: Option<u64>, failure: Option<&str>) -> Vec<Work<H>> {
        let mut seconds = Some(0);
        let mut there = Vec::new();
        let known = job.record.audio.len();
        for (index, path) in job.record.audio.iter().enumerate() {
            let length = match last.filter(|_| index + 1 == known) {
                Some(length) => Ok(length),
                None => self.length(&job.record.root, path).await,
            };
            match length {
                // An instance ended before a second was in it.
                Ok(0) => continue,
                Ok(length) => seconds = seconds.map(|seconds| seconds + length),
                // An instance ended before it made the file.
                Err(error) if error.code == code::NOT_FOUND => continue,
                // It is there, so it may still be read when it is sent.
                Err(error) => {
                    self.failed("a recording to measure", &error);
                    seconds = None;
                }
            }
            there.push(path.clone());
        }
        if !there.is_empty() {
            job.record.audio = there;
        }
        job.record.seconds = seconds;
        let failure = failure.or((seconds == Some(0)).then_some(texts::NOTHING));
        job.record.error = failure.map(Label::from);
        job.record.state = match failure {
            Some(_) => State::Failed,
            None => self.after_recording().await,
        };
        self.settle_on(job).await;
        self.forget_pause(&job.at).await;
        match job.record.state {
            State::Transcribing => vec![Work::Transcribe(Box::new(job.clone()))],
            _ => Vec::new(),
        }
    }

    /// What becomes of a recording that is whole.
    pub(super) async fn after_recording(&self) -> State {
        match self.transcribes().await {
            Ok(true) => State::Transcribing,
            // Nothing is sent when it is not known.
            Ok(false) | Err(_) => State::Recorded,
        }
    }

    async fn length(&self, root: &str, path: &str) -> Result<u64, Error> {
        let file = self.open(root, path).await?;
        let mut source = self.host.read(whole(file.blob)).await?;
        let mut length = Length::default();
        let mut size = 0;
        while let Some(bytes) = source.next().await {
            size += bytes.len() as u64;
            length.push(&bytes);
        }
        if size < file.size {
            return Err(Error::new(code::FAILED, "the file was not read whole"));
        }
        Ok(length.seconds())
    }

    // On the call's screen.

    /// The user's click. The host stops, so that its mark says the truth, and
    /// a new instance finds it as it is.
    pub(super) async fn pause(&self, at: &CallRef, paused: bool) -> Result<(), Error> {
        self.hand_over(at, paused).await?;
        let stored = of_call(at, PAUSED);
        let op = if paused {
            Op::Put(Stored::new(stored, json!(true)))
        } else {
            Op::Delete(stored)
        };
        if let Err(error) = self.batch(vec![op]).await {
            self.failed("a pause", &error);
        }
        if self.active.borrow().contains(at) {
            self.show_recording(at, Some(paused)).await;
        }
        Ok(())
    }

    async fn forget_pause(&self, at: &CallRef) {
        let ops = vec![Op::Delete(of_call(at, PAUSED))];
        if let Err(error) = self.batch(ops).await {
            self.failed("a pause", &error);
        }
    }

    async fn show_recording(&self, at: &CallRef, paused: Option<bool>) {
        let tree = paused.map(|paused| Tree::Band(view::recording(paused)));
        let key = UiKey::Call(at.clone());
        let set = self.set_tree(draft::CALL_BAND, key, tree, Keep::Session);
        if let Err(error) = super::unless_gone(set.await) {
            self.failed("the band of a call", &error);
        }
    }

    // What was cut off.

    /// Picks up an account's calls whose work a crash or a quit cut off. When
    /// Parlo starts, `whole`, also the recordings that never ended, and what
    /// only the folder knows of.
    pub(super) async fn recover(&self, account: &str, whole: bool) -> Vec<Work<H>> {
        let _turn = self.recovering.turn().await;
        let mut work = Vec::new();
        let mut known = BTreeSet::new();
        let mut after = None;
        loop {
            let page = match self.page(Some(account), after).await {
                Ok(page) => page,
                Err(error) => {
                    self.failed("the calls", &error);
                    return work;
                }
            };
            for (at, record) in page.records.into_iter().filter_map(read) {
                known.insert((record.root.clone(), record.stem.clone()));
                let cut_off = match record.state {
                    State::Transcribing => true,
                    State::Recording => whole,
                    _ => record.undrawn,
                };
                if cut_off {
                    let meta = self.meta_of(&at, &record).await;
                    let kept = true;
                    let job = Job {
                        at,
                        record,
                        meta,
                        kept,
                    };
                    work.extend(self.pick_up(job).await);
                }
            }
            after = page.after;
            if after.is_none() {
                break;
            }
        }
        if whole {
            match self.unfinished(account, &known).await {
                Ok(jobs) => {
                    for job in jobs {
                        work.extend(self.pick_up(job).await);
                    }
                }
                Err(error) => self.failed("the folder of recordings", &error),
            }
        }
        work
    }

    async fn pick_up(&self, mut job: Job) -> Vec<Work<H>> {
        let busy =
            self.active.borrow().contains(&job.at) || self.running.borrow().contains(&job.at);
        if busy {
            return Vec::new();
        }
        match job.record.state {
            State::Transcribing if job.record.seconds.is_some() => {
                return vec![Work::Transcribe(Box::new(job))];
            }
            State::Transcribing | State::Recording => {}
            _ => {
                self.show(&mut job).await;
                return Vec::new();
            }
        }
        self.close(&mut job, None, None).await
    }

    /// The calls whose `.json` says that something is left to do, and which
    /// have no record: their chat was cleared, the archive is a new one, or
    /// Parlo recorded them while this was a part of it.
    async fn unfinished(
        &self,
        account: &str,
        known: &BTreeSet<(String, String)>,
    ) -> Result<Vec<Job>, Error> {
        let mut jobs = Vec::new();
        for folder in self
            .folders()
            .await?
            .iter()
            .filter(|folder| folder.writable)
        {
            let root = &folder.root;
            let contacts = self.files(root, &store::account_folder(account)).await?;
            for contact in contacts.iter().filter(|entry| entry.folder) {
                let entries = self.files(root, &contact.path).await?;
                let paths = entries.iter().filter(|entry| !entry.folder);
                for (stem, files) in store::calls(paths.map(|entry| entry.path.as_str())) {
                    if known.contains(&(root.clone(), stem.clone())) {
                        continue;
                    }
                    let meta = self.meta(root, &stem).await;
                    let Some(meta) = meta.filter(|meta| meta.state.is_unfinished()) else {
                        continue;
                    };
                    jobs.push(Job {
                        at: CallRef {
                            account: account.to_owned(),
                            chat: meta.chat.clone(),
                            call: meta.call_id.clone(),
                        },
                        record: Record {
                            began: meta.began,
                            from_me: meta.from_me,
                            state: meta.state,
                            root: root.clone(),
                            stem,
                            audio: files.audio,
                            seconds: meta.duration,
                            text: None,
                            error: None,
                            parts: None,
                            undrawn: false,
                        },
                        meta,
                        kept: false,
                    });
                }
            }
        }
        Ok(jobs)
    }
}

/// Writes the sound of a call to its file until the call ends, and answers how
/// many seconds it has.
async fn listen(
    mut recorder: Recorder,
    mut sound: impl Source,
    mut file: impl Sink,
) -> Result<u64, Error> {
    let broken = |broken: crate::ogg_opus::Broken| Error::new(code::FAILED, broken.0);
    let mut frames = Frames::default();
    file.write(recorder.take()).await?;
    while let Some(bytes) = sound.next().await {
        frames.push(&bytes);
        for frame in frames.by_ref() {
            recorder.push(&frame).map_err(broken)?;
        }
        let page = recorder.take();
        if !page.is_empty() {
            file.write(page).await?;
        }
    }
    let (rest, seconds) = recorder.finish().map_err(broken)?;
    file.write(rest).await?;
    file.finish().await?;
    Ok(seconds)
}
