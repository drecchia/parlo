//! Parlo (fork): the worker's side of call transcription
//! ([`crate::call_transcription`]).
//!
//! A call this worker owns starts recording when it goes active, if recording
//! is on and the call was tapped when it was set up; the call's mute reaches
//! the recorder as it changes. When the call ends the file is closed, its
//! `.json` says it is being transcribed, and a blocking task sends it to the
//! provider, part by part; the answer comes back as a command, which files the
//! transcript in the archive and beside the audio. Work a crash or a quit cut
//! off is picked up the next time the worker is configured.

use std::collections::HashSet;

use super::*;
use crate::call_transcription::recorder::{self, Recording};
use crate::call_transcription::store::{self, CallFiles, Meta};
use crate::call_transcription::{self as feature, Record, WorkerConfig};
use crate::calls::{Call, CallPhase, CallUpdate};

/// This worker's call transcription.
#[derive(Default)]
pub(super) struct Transcriber {
    config: Option<WorkerConfig>,
    active: Option<Active>,
    /// Calls being transcribed, by chat and call id.
    running: HashSet<(String, String)>,
}

/// The call being recorded.
struct Active {
    recording: Recording,
    files: CallFiles,
    meta: Meta,
}

/// Sends a recording to the provider, cut into parts it accepts, and joins
/// the parts' texts.
fn transcribe(config: &WorkerConfig, audio: &std::path::Path) -> Result<String, String> {
    let request = feature::provider::Request::build(config)?;
    let key = feature::provider::api_key()
        .map_err(|error| format!("{error:#}"))?
        .ok_or_else(|| "No API key is saved for call transcription".to_owned())?;
    let parts = recorder::split(audio, feature::PART_SECONDS)?;
    let cut = parts.iter().any(|part| part != audio);
    let mut texts = Vec::new();
    let mut failure = None;
    for part in &parts {
        match feature::provider::transcribe(&request, part, &key) {
            Ok(text) => texts.push(text),
            Err(error) => {
                failure = Some(error);
                break;
            }
        }
    }
    if cut {
        for part in &parts {
            let _ = std::fs::remove_file(part);
        }
    }
    match failure {
        Some(error) => Err(error),
        None => Ok(texts
            .into_iter()
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n")),
    }
}

impl Worker {
    fn emit_call_transcription(&self, event: feature::Event) {
        self.emit(Event::CallTranscription(event));
    }

    pub(super) fn call_transcription_command(&mut self, command: feature::Command) {
        match command {
            feature::Command::Configure(config) => self.configure_call_transcription(config),
            feature::Command::Pause { generation, paused } => {
                let Some(active) = self
                    .call_transcription
                    .active
                    .as_ref()
                    .filter(|active| active.recording.generation() == generation)
                else {
                    return;
                };
                active.recording.set_paused(paused);
                log::info!("[CALL] recording for transcription paused={paused}");
                self.emit_call_transcription(feature::Event::Recording {
                    generation,
                    state: if paused {
                        feature::Recording::Paused
                    } else {
                        feature::Recording::Running
                    },
                });
            }
            feature::Command::Retry { chat, call_id } => {
                match self.archive.call_transcription(&chat, &call_id) {
                    Ok(Some(record)) => self.start_call_transcription(record),
                    Ok(None) => {}
                    Err(error) => log::warn!("[CALL] a call transcript could not be read: {error}"),
                }
            }
            feature::Command::PickFolder => {
                let events = self.events.clone();
                let waker = self.waker.clone();
                tokio::task::spawn_blocking(move || {
                    if let Some(path) = rfd::FileDialog::new()
                        .set_title("Choose a folder for recorded calls")
                        .pick_folder()
                    {
                        let _ = events
                            .send(Event::CallTranscription(feature::Event::FolderPicked(path)));
                        waker.wake();
                    }
                });
            }
            feature::Command::List { chat } => {
                let folder = self.call_transcription_folder();
                let events = self.events.clone();
                let waker = self.waker.clone();
                tokio::task::spawn_blocking(move || {
                    let calls = folder
                        .map(|folder| store::list(&folder, &chat))
                        .unwrap_or_default();
                    let _ = events.send(Event::CallTranscription(feature::Event::Listed {
                        chat,
                        calls,
                    }));
                    waker.wake();
                });
            }
            feature::Command::SaveCopy { audio } => {
                let locale = self.locale;
                let events = self.events.clone();
                let waker = self.waker.clone();
                tokio::task::spawn_blocking(move || {
                    let name = audio
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "call.ogg".to_owned());
                    let Some(target) = rfd::FileDialog::new()
                        .set_title("Save a copy of the call")
                        .set_file_name(&name)
                        .save_file()
                    else {
                        return;
                    };
                    if let Err(error) = std::fs::copy(&audio, &target) {
                        let _ = events.send(Event::Error(
                            crate::call_transcription::i18n::gettext(
                                locale,
                                "Could not save the recording: {error}",
                            )
                            .replace("{error}", &error.to_string()),
                        ));
                        waker.wake();
                    }
                });
            }
            feature::Command::Finished {
                chat,
                call_id,
                result,
            } => self.call_transcription_finished(chat, call_id, result),
        }
    }

    fn call_transcription_folder(&self) -> Option<std::path::PathBuf> {
        self.call_transcription
            .config
            .as_ref()
            .map(|config| config.folder.clone())
    }

    fn configure_call_transcription(&mut self, config: WorkerConfig) {
        recorder::set_armed(config.enabled);
        let first = self.call_transcription.config.is_none();
        let enabled = config.enabled;
        self.call_transcription.config = Some(config);
        if first {
            match self.archive.call_transcriptions() {
                Ok(records) => self.emit_call_transcription(feature::Event::All(records)),
                Err(error) => log::warn!("[CALL] call transcripts could not be read: {error}"),
            }
        }
        if enabled && first {
            self.recover_call_transcriptions();
        }
    }

    /// Picks up what a crash or a quit cut off: recordings whose call never
    /// said it ended, and transcriptions the provider never answered. With
    /// transcription off they are kept as recordings only.
    fn recover_call_transcriptions(&mut self) {
        let Some(config) = self.call_transcription.config.clone() else {
            return;
        };
        let folder = config.folder.clone();
        let current = self
            .call_transcription
            .active
            .as_ref()
            .map(|active| active.files.meta.clone());
        let found = store::unfinished(&folder);
        if !found.is_empty() {
            log::info!(
                "[CALL] picking up {} call transcriptions cut off",
                found.len()
            );
        }
        for listed in found {
            if current.as_ref() == Some(&listed.files.meta) {
                continue;
            }
            let mut meta = listed.meta;
            if meta.duration.is_none() {
                meta.duration = recorder::duration(&listed.files.audio).ok();
            }
            meta.state = if config.transcribe {
                feature::State::Transcribing
            } else {
                feature::State::Recorded
            };
            if let Err(error) = store::write_meta(&listed.files.meta, &meta) {
                log::warn!("[CALL] a cut-off call could not be updated: {error}");
            }
            let record = Record {
                chat: meta.chat.clone(),
                call_id: meta.call_id.clone(),
                began: meta.began,
                from_me: meta.from_me,
                state: meta.state,
                text: None,
                error: None,
                audio: listed.files.audio.clone(),
            };
            if config.transcribe {
                self.start_call_transcription(record);
            } else {
                self.file_call_transcription(&record);
            }
        }
    }

    /// Follows the call's updates: starts recording once it is active, and
    /// passes its mute on.
    pub(super) fn follow_call_recording(&mut self, update: &CallUpdate) {
        if let Some(active) = self
            .call_transcription
            .active
            .as_ref()
            .filter(|active| active.recording.generation() == update.generation)
        {
            active.recording.set_muted(update.muted);
            return;
        }
        let Some(config) = self
            .call_transcription
            .config
            .clone()
            .filter(|config| config.enabled)
        else {
            return;
        };
        // A call joined through a link belongs to no chat.
        if update.phase != CallPhase::Active
            || self.call_transcription.active.is_some()
            || update.chat.is_empty()
            || update.group.as_ref().is_some_and(|group| group.link)
        {
            return;
        }
        let Some(call) = self
            .call
            .as_ref()
            .map(|runtime| &runtime.call)
            .filter(|call| call.generation() == update.generation)
        else {
            return;
        };
        let call_id = call.call_id().to_owned();
        let began = call.began();
        let files = CallFiles::new(&config.folder, &update.chat, &call_id, began);
        let mut meta = Meta::new(
            &update.chat,
            &call_id,
            began,
            update.direction == crate::model::CallDirection::Outgoing,
        );
        meta.video = update.video;
        meta.group = update.group.is_some();
        meta.contact = Some(self.call_contact_name(&update.chat));
        let recording = match Recording::start(
            update.generation,
            &files.audio,
            config.channels,
            update.muted,
        ) {
            // Set up before recording was turned on: there is no tap.
            None => return,
            Some(Err(error)) => {
                log::warn!("[CALL] the call could not be recorded: {error}");
                self.emit(Event::Error(error));
                return;
            }
            Some(Ok(recording)) => recording,
        };
        if let Err(error) = store::write_meta(&files.meta, &meta) {
            log::warn!("[CALL] the recorded call's details could not be saved: {error}");
        }
        log::info!("[CALL] recording for transcription call_id={call_id}");
        self.emit_call_transcription(feature::Event::Recording {
            generation: update.generation,
            state: feature::Recording::Running,
        });
        self.call_transcription.active = Some(Active {
            recording,
            files,
            meta,
        });
    }

    fn call_contact_name(&self, chat: &str) -> String {
        self.archive
            .chat(chat)
            .ok()
            .flatten()
            .map(|chat| chat.name)
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| self.chat_name(chat, None))
    }

    /// Closes the recording of a call that ended and, with transcription on,
    /// sends it off.
    pub(super) fn call_recording_finished(&mut self, call: &Call) {
        let Some(active) = self
            .call_transcription
            .active
            .take_if(|active| active.recording.generation() == call.generation())
        else {
            return;
        };
        self.emit_call_transcription(feature::Event::Recording {
            generation: call.generation(),
            state: feature::Recording::Stopped,
        });
        let Active {
            recording,
            files,
            mut meta,
        } = active;
        let stopped = recording.stop();
        let transcribe = self
            .call_transcription
            .config
            .as_ref()
            .is_some_and(|config| config.transcribe);
        let mut record = Record {
            chat: meta.chat.clone(),
            call_id: meta.call_id.clone(),
            began: meta.began,
            from_me: meta.from_me,
            state: if transcribe {
                feature::State::Transcribing
            } else {
                feature::State::Recorded
            },
            text: None,
            error: None,
            audio: files.audio.clone(),
        };
        match stopped {
            Ok(summary) if summary.seconds > 0 => meta.duration = Some(summary.seconds),
            Ok(_) => {
                record.state = feature::State::Failed;
                record.error = Some("Nothing was recorded".to_owned());
            }
            Err(error) => {
                record.state = feature::State::Failed;
                record.error = Some(error);
            }
        }
        meta.state = record.state;
        meta.error = record.error.clone();
        if let Err(error) = store::write_meta(&files.meta, &meta) {
            log::warn!("[CALL] the recorded call's details could not be saved: {error}");
        }
        if record.state == feature::State::Transcribing {
            self.start_call_transcription(record);
        } else {
            self.file_call_transcription(&record);
        }
    }

    fn file_call_transcription(&self, record: &Record) {
        if let Err(error) = self.archive.save_call_transcription(record) {
            log::warn!("[CALL] a call transcript could not be filed: {error}");
        }
        self.emit_call_transcription(feature::Event::Updated(record.clone()));
    }

    /// Sends a recorded call to the provider, unless it is already there or
    /// transcription is off.
    fn start_call_transcription(&mut self, mut record: Record) {
        let Some(config) = self
            .call_transcription
            .config
            .clone()
            .filter(|config| config.transcribe)
        else {
            return;
        };
        let key = (record.chat.clone(), record.call_id.clone());
        if !self.call_transcription.running.insert(key) {
            return;
        }
        record.state = feature::State::Transcribing;
        record.error = None;
        self.file_call_transcription(&record);
        let commands = self.commands.clone();
        let waker = self.waker.clone();
        tokio::task::spawn_blocking(move || {
            let result = if record.audio.is_file() {
                transcribe(&config, &record.audio)
            } else {
                Err("The recording is no longer in its folder".to_owned())
            };
            let _ = commands.send(Command::CallTranscription(feature::Command::Finished {
                chat: record.chat,
                call_id: record.call_id,
                result,
            }));
            waker.wake();
        });
    }

    fn call_transcription_finished(
        &mut self,
        chat: String,
        call_id: String,
        result: Result<String, String>,
    ) {
        self.call_transcription
            .running
            .remove(&(chat.clone(), call_id.clone()));
        let mut record = match self.archive.call_transcription(&chat, &call_id) {
            Ok(Some(record)) => record,
            Ok(None) => return,
            Err(error) => {
                log::warn!("[CALL] a call transcript could not be read: {error}");
                return;
            }
        };
        let files = CallFiles::at(&record.audio);
        let mut meta = store::read_meta(&files.meta)
            .unwrap_or_else(|_| Meta::new(&chat, &call_id, record.began, record.from_me));
        match result {
            Ok(text) => {
                if meta.contact.is_none() {
                    meta.contact = Some(self.call_contact_name(&chat));
                }
                match store::write_transcript(&files.transcript, &meta, &text) {
                    Ok(()) => {
                        record.state = feature::State::Done;
                        record.text = Some(text);
                        record.error = None;
                    }
                    Err(error) => {
                        record.state = feature::State::Failed;
                        record.error = Some(error);
                    }
                }
            }
            Err(error) => {
                log::warn!("[CALL] a call transcription failed: {error}");
                record.state = feature::State::Failed;
                record.error = Some(error);
            }
        }
        meta.state = record.state;
        meta.error = record.error.clone();
        if let Err(error) = store::write_meta(&files.meta, &meta) {
            log::warn!("[CALL] the recorded call's details could not be saved: {error}");
        }
        self.file_call_transcription(&record);
    }
}
