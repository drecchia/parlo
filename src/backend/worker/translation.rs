//! Parlo (fork): translations ([`crate::translation`]) on the account's
//! runtime: the archive and the cache first, then the models on blocking
//! tasks, a few at once ([`tr::Jobs`]). The keyring is read only on those
//! tasks. Logs name counts only, never a text, a language pair or the key.

use std::time::Instant;

use super::*;
use crate::translation::{self as tr, Admit, Answer, Ended, Job, Mode, Stored, Subject, Usage};

impl Worker {
    pub(super) fn translation_command(&mut self, command: tr::Command) {
        match command {
            tr::Command::Translate(job) => self.translate(job),
            tr::Command::Finished(job, result, usage) => self.finished(job, result, usage),
            tr::Command::Resume => {
                let ended = self.translation.resume(Instant::now());
                self.follow(ended, &Err(tr::RATE_LIMITED.to_owned()));
            }
            tr::Command::Load(chat) => {
                let entries = self
                    .archive
                    .translations(&chat, tr::window::LOAD_LIMIT)
                    .unwrap_or_else(|error| {
                        log::warn!("translation: could not read stored translations: {error}");
                        Vec::new()
                    });
                self.emit(Event::Translation(tr::Event::Stored { chat, entries }));
            }
            tr::Command::Seed {
                chat,
                edited,
                text,
                target,
                model,
                answer,
            } => self.seed(chat, edited, text, target, model, answer),
            tr::Command::Test(config) => {
                let events = self.events.clone();
                let waker = self.waker.clone();
                tokio::task::spawn_blocking(move || {
                    let (result, usage) = guarded(|| {
                        match translation_key()
                            .and_then(|key| tr::provider::Endpoint::new(&config, key))
                        {
                            Ok(endpoint) => tr::provider::test(&endpoint, &config),
                            Err(error) => (Err(error), Usage::default()),
                        }
                    });
                    let _ = events.send(Event::Translation(tr::Event::Tested(result, usage)));
                    waker.wake();
                });
            }
            tr::Command::SetKey(key) => {
                let events = self.events.clone();
                let waker = self.waker.clone();
                tokio::task::spawn_blocking(move || {
                    let result = tr::provider::set_api_key(&key.0)
                        .map(|()| !key.0.trim().is_empty())
                        .map_err(|error| format!("{error:#}"));
                    let _ = events.send(Event::Translation(tr::Event::KeySaved(result)));
                    waker.wake();
                });
            }
            tr::Command::CheckKey => {
                if !tr::provider::claim_key_check() {
                    return;
                }
                let waker = self.waker.clone();
                tokio::task::spawn_blocking(move || {
                    tr::provider::check_key();
                    waker.wake();
                });
            }
        }
    }

    /// Answers from the archive, the local rules or the cache when it can,
    /// and asks the models otherwise. A request made on purpose, or text
    /// going out, never takes a known "already in that language".
    fn translate(&mut self, job: Job) {
        let takes = |answer: &Answer| job.mode.takes_same() || *answer != Answer::Same;
        if let Subject::Message(message) = &job.subject
            && let Ok(Some(stored)) = self.archive.translation(&job.chat, message, &job.target)
            && stored.source == tr::digest(&job.text)
            && takes(&stored.answer)
        {
            self.translated(job, Ok(stored.answer), false);
            return;
        }
        if !tr::needs_model(&job.text) {
            self.translated(job, Ok(Answer::Same), false);
            return;
        }
        if let Some(answer) = self
            .translation
            .cache
            .get(&job.text, &job.target, &job.config.model)
            && takes(&answer)
        {
            self.translated(job, Ok(answer), true);
            return;
        }
        if job.mode == Mode::Own {
            // Not one we sent translated: it reads as written.
            self.translated(job, Ok(Answer::Same), false);
            return;
        }
        match self.translation.admit(job, Instant::now()) {
            Admit::Start(job) => self.request(job),
            Admit::Wait => {}
            Admit::Refuse(job) => self.translated(job, Err(tr::RATE_LIMITED.to_owned()), false),
        }
        self.drop_overflow();
    }

    /// Asks the models on a blocking task, the key read there. Whatever
    /// happens there, even a panic, the answer comes back, so the request's
    /// slot is freed.
    fn request(&self, job: Job) {
        let commands = self.commands.clone();
        tokio::task::spawn_blocking(move || {
            let (result, usage) = guarded(|| {
                match translation_key()
                    .and_then(|key| tr::provider::Endpoint::new(&job.config, key))
                {
                    Ok(endpoint) => tr::run(
                        &endpoint,
                        &job.config,
                        &job.text,
                        &job.target,
                        job.mode.classifies(),
                    ),
                    Err(error) => (Err(error), Usage::default()),
                }
            });
            let _ = commands.send(Command::Translation(tr::Command::Finished(
                job, result, usage,
            )));
        });
    }

    /// A request's answer: for its job, those that asked the same, and the
    /// next requests. A limited provider pauses requests until a timer
    /// resumes them.
    fn finished(&mut self, job: Job, result: Result<Answer, String>, usage: Usage) {
        if usage.calls > 0 {
            log::info!(
                "translation: {} model request(s), {} tokens",
                usage.calls,
                usage.tokens
            );
            self.emit(Event::Translation(tr::Event::Used(usage)));
        }
        if result.is_err() {
            log::warn!("translation: a request failed");
        }
        if let Ok(answer) = &result
            && (job.mode.takes_same() || *answer != Answer::Same)
        {
            self.translation
                .cache
                .put(&job.text, &job.target, &job.config.model, answer.clone());
        }
        let limited = result
            .as_ref()
            .is_err_and(|error| error == tr::RATE_LIMITED);
        let now = Instant::now();
        if limited {
            // Wakes at the very end of the pause [`tr::Jobs::end`] sets.
            let until = tokio::time::Instant::from_std(now + tr::PAUSE);
            let commands = self.commands.clone();
            tokio::spawn(async move {
                tokio::time::sleep_until(until).await;
                let _ = commands.send(Command::Translation(tr::Command::Resume));
            });
        }
        let ended = self.translation.end(job, limited, now);
        self.follow(ended, &result);
    }

    /// Answers the jobs a request or a pause ended, and makes the next
    /// requests.
    fn follow(&mut self, ended: Ended, result: &Result<Answer, String>) {
        for job in ended.answered {
            self.translated(job, result.clone(), true);
        }
        for job in ended.refused {
            self.translated(job, Err(tr::RATE_LIMITED.to_owned()), false);
        }
        for job in ended.start {
            self.request(job);
        }
        self.drop_overflow();
    }

    /// Tells the window of automatic jobs dropped from a full queue, so
    /// they are asked again when their message shows again.
    fn drop_overflow(&mut self) {
        for job in self.translation.take_dropped() {
            if let Subject::Message(message) = job.subject {
                self.emit(Event::Translation(tr::Event::Dropped {
                    chat: job.chat,
                    message,
                }));
            }
        }
    }

    /// Tells the window, and keeps a message's new answer in the archive.
    fn translated(&mut self, job: Job, result: Result<Answer, String>, keep: bool) {
        let source = tr::digest(&job.text);
        if keep && let (Subject::Message(message), Ok(answer)) = (&job.subject, &result) {
            self.keep_translation(&job.chat, message, &job.target, &source, answer);
        }
        self.emit(Event::Translation(tr::Event::Done {
            chat: job.chat,
            subject: job.subject,
            target: job.target,
            source,
            result,
        }));
    }

    fn keep_translation(
        &mut self,
        chat: &str,
        message: &str,
        target: &str,
        source: &str,
        answer: &Answer,
    ) {
        let stored = Stored {
            message: message.to_owned(),
            target: target.to_owned(),
            source: source.to_owned(),
            answer: answer.clone(),
        };
        if let Err(error) = self
            .archive
            .set_translation(chat, &stored, crate::util::now())
        {
            log::warn!("translation: could not keep a translation: {error}");
        }
    }

    /// What we wrote for a text just sent translated: in the cache, and in
    /// the archive against the sent message. An edit names its message (a
    /// failed edit leaves a text whose digest does not match). A new message
    /// is our newest in the chat when the send stored it just now, still
    /// pending, with that text; a send refused before that keeps nothing.
    /// A caption, stored once its upload ends, is kept when its band asks
    /// the cache.
    fn seed(
        &mut self,
        chat: ChatId,
        edited: Option<String>,
        text: String,
        target: String,
        model: String,
        answer: Answer,
    ) {
        self.translation
            .cache
            .put(&text, &target, &model, answer.clone());
        let id = match edited {
            Some(id) => id,
            None => {
                let Some(id) = self
                    .archive
                    .latest_id_from(&chat, &self.me())
                    .ok()
                    .flatten()
                else {
                    return;
                };
                let sent = self.archive.message(&chat, &id).ok().flatten();
                let just_sent = sent.as_ref().is_some_and(|message| {
                    message.status == Delivery::Pending
                        && message.timestamp >= crate::util::now() - SEED_WINDOW
                        && tr::translatable(&message.content)
                            .is_some_and(|sent| sent.trim() == text.trim())
                });
                if !just_sent {
                    return;
                }
                id
            }
        };
        self.keep_translation(&chat, &id, &target, &tr::digest(&text), &answer);
    }
}

/// Seconds a message stored by a send counts as just sent for its seed.
const SEED_WINDOW: i64 = 5;

/// Runs a request's work, a panic turned into an error, so that its
/// answer is always sent. (Release builds abort on a panic.)
fn guarded<T>(work: impl FnOnce() -> (Result<T, String>, Usage)) -> (Result<T, String>, Usage) {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work))
        .unwrap_or_else(|_| (Err(tr::STOPPED.to_owned()), Usage::default()))
}

/// The stored API key. Blocks on the keyring.
fn translation_key() -> Result<zeroize::Zeroizing<String>, String> {
    match tr::provider::api_key() {
        Ok(Some(key)) => Ok(key),
        Ok(None) => Err(tr::NO_KEY.to_owned()),
        Err(error) => Err(format!("{error:#}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Message;

    const CHAT: &str = super::super::receipt_tests::PEER;

    fn seed(worker: &mut Worker, edited: Option<&str>, text: &str) {
        worker.translation_command(tr::Command::Seed {
            chat: CHAT.into(),
            edited: edited.map(str::to_owned),
            text: text.into(),
            target: "Portuguese".into(),
            model: "model".into(),
            answer: Answer::Text("oi".into()),
        });
    }

    fn kept(worker: &Worker, message: &str) -> bool {
        worker
            .archive
            .translation(CHAT, message, "Portuguese")
            .unwrap()
            .is_some()
    }

    fn own(id: &str, timestamp: i64, status: Delivery) -> Message {
        Message {
            status,
            ..super::super::receipt_tests::own_message(id, timestamp)
        }
    }

    #[test]
    fn what_we_wrote_is_kept_against_the_message_just_sent_only() {
        let (mut worker, _events, _, _) = super::super::receipt_tests::worker();
        worker.archive.ensure_chat(CHAT, "Fixture").unwrap();
        let now = crate::util::now();
        // An older message with the same text, and the send then refused.
        worker
            .archive
            .insert_message(&own("old", now - 60, Delivery::Sent), None)
            .unwrap();
        seed(&mut worker, None, "hi");
        assert!(!kept(&worker, "old"));
        // The send stored its message.
        worker
            .archive
            .insert_message(&own("new", now, Delivery::Pending), None)
            .unwrap();
        seed(&mut worker, None, "hi");
        assert!(kept(&worker, "new"));
    }

    #[test]
    fn an_edit_keeps_what_we_wrote_against_its_message() {
        let (mut worker, _events, _, _) = super::super::receipt_tests::worker();
        worker.archive.ensure_chat(CHAT, "Fixture").unwrap();
        // The edit is not stored yet: the old text is still there.
        worker
            .archive
            .insert_message(&own("edited", 1, Delivery::Read), None)
            .unwrap();
        seed(&mut worker, Some("edited"), "hello");
        assert!(kept(&worker, "edited"));
    }
}
