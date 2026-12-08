//! Parlo (fork): automatic transcription of new incoming voice messages
//! (#92). The decisions and the queue live in [`crate::transcribe::auto`];
//! this hands each queued voice message to the manual path,
//! [`Worker::transcribe`], a few at a time.

use super::*;

impl Worker {
    /// Applies the setup from the window: `Some` while a provider is usable,
    /// `None` to stop. Turning it on never reaches back into history: only
    /// voice messages that arrive afterwards are queued. When Settings stops
    /// covering every chat, only the chosen chats' waiting messages stay.
    pub(super) fn set_auto_transcription(&mut self, setup: Option<crate::transcribe::auto::Setup>) {
        self.auto_transcriptions.configure(setup);
        if !self.auto_transcriptions.every_chat() {
            let archive = &self.archive;
            self.auto_transcriptions
                .keep_waiting(|chat| archive.auto_transcribe(chat).unwrap_or(false));
        }
        self.pump_auto_transcriptions();
    }

    /// Chooses a chat for automatic transcription, or lets it go. A chat let
    /// go while Settings does not cover every chat loses its waiting
    /// messages; those under way finish.
    pub(super) fn set_chat_auto_transcribe(&mut self, chat: ChatId, on: bool) {
        if let Err(error) = self.archive.set_auto_transcribe(&chat, on) {
            log::warn!("could not store the chat's automatic transcription: {error}");
        }
        if !on && !self.auto_transcriptions.every_chat() {
            self.auto_transcriptions
                .keep_waiting(|waiting| waiting != chat.as_str());
        }
        self.emit_chat(&chat);
    }

    /// Queues a new voice message from someone else, when Settings covers
    /// every chat or its chat was chosen.
    pub(super) fn offer_auto_transcription(&mut self, chat: ChatId, id: String) {
        if !self.auto_transcriptions.enabled() {
            return;
        }
        let chosen = !self.auto_transcriptions.every_chat()
            && self.archive.auto_transcribe(&chat).unwrap_or(false);
        if self.auto_transcriptions.offer(chat, id, chosen) {
            self.pump_auto_transcriptions();
        }
    }

    /// Starts queued voice messages while there is room. One with a
    /// transcript already filed, or a manual transcription under way, is
    /// never sent again.
    pub(super) fn pump_auto_transcriptions(&mut self) {
        if self.auto_pumping {
            return;
        }
        self.auto_pumping = true;
        while let Some((chat, id, config)) = self.auto_transcriptions.start_next() {
            let key = (chat.clone(), id.clone());
            let filed = matches!(self.archive.transcription(&chat, &id), Ok(Some(_)));
            if filed || self.transcriptions.contains(&key) {
                self.auto_transcriptions.settled(&chat, &id);
                continue;
            }
            self.emit(Event::Transcribing {
                chat: chat.clone(),
                message: id.clone(),
            });
            self.transcribe(chat, id, config);
        }
        self.auto_pumping = false;
    }
}

#[cfg(test)]
mod tests {
    use super::super::receipt_tests::{PEER, own_message, worker};
    use super::*;
    use crate::settings::TranscriptionProvider;
    use crate::transcribe::TranscriptionConfig;

    fn config() -> crate::transcribe::auto::Setup {
        setup(true)
    }

    fn setup(every_chat: bool) -> crate::transcribe::auto::Setup {
        crate::transcribe::auto::Setup {
            config: TranscriptionConfig::resolve(TranscriptionProvider::OpenAiCompatible, "", ""),
            every_chat,
        }
    }

    fn voice(id: &str, from_me: bool) -> Message {
        Message {
            from_me,
            sender: PEER.into(),
            status: Delivery::None,
            content: Content::Audio {
                media: Media {
                    mime: "audio/ogg; codecs=opus".into(),
                    size: 1000,
                    width: None,
                    height: None,
                    album: None,
                    path: None,
                    state: Default::default(),
                },
                seconds: Some(3),
                voice_note: true,
                waveform: Vec::new(),
            },
            ..own_message(id, crate::util::now())
        }
    }

    fn started(events: &std::sync::mpsc::Receiver<Event>) -> Vec<String> {
        events
            .try_iter()
            .filter_map(|event| match event {
                Event::Transcribing { message, .. } => Some(message),
                _ => None,
            })
            .collect()
    }

    /// With the setting on, a new voice message from someone else goes down
    /// the manual path at once; here, offline, its download fails, which the
    /// band reports and which frees the queue.
    #[test]
    fn a_new_incoming_voice_message_is_transcribed_without_a_click() {
        let (mut worker, events, _, _) = worker();
        worker.set_auto_transcription(Some(config()));
        worker.store_message(voice("theirs", false), None, None);
        let events: Vec<Event> = events.try_iter().collect();
        assert!(events.iter().any(
            |event| matches!(event, Event::Transcribing { message, .. } if message == "theirs")
        ));
        assert!(events.iter().any(|event| matches!(
            event,
            Event::Transcribed { message, text: Err(_), .. } if message == "theirs"
        )));
        assert_eq!(worker.auto_transcriptions.running(), 0);
        assert!(worker.transcriptions.is_empty());
    }

    #[test]
    fn nothing_is_sent_while_the_setting_is_off() {
        let (mut worker, events, _, _) = worker();
        worker.store_message(voice("theirs", false), None, None);
        worker.set_auto_transcription(Some(config()));
        assert!(
            started(&events).is_empty(),
            "turning it on reaches no backlog"
        );
        worker.set_auto_transcription(None);
        worker.store_message(voice("later", false), None, None);
        assert!(started(&events).is_empty());
    }

    #[test]
    fn own_history_and_repeated_voice_messages_are_left_alone() {
        let (mut worker, events, _, _) = worker();
        worker.set_auto_transcription(Some(config()));
        worker.store_message(voice("mine", true), None, None);
        worker.syncing = true;
        worker.store_message(voice("history", false), None, None);
        worker.syncing = false;
        // The same message delivered again is not new.
        worker.store_message(voice("history", false), None, None);
        assert!(started(&events).is_empty());
    }

    #[test]
    fn a_voice_message_already_transcribed_is_not_sent_again() {
        let (mut worker, events, _, _) = worker();
        worker
            .archive
            .set_transcription(
                PEER,
                "theirs",
                &crate::archive::Transcription {
                    text: "Hello".into(),
                    provider_kind: "openai".into(),
                    model: "whisper-1".into(),
                    source_sha256: String::new(),
                    created_at: 1,
                },
            )
            .unwrap();
        worker.set_auto_transcription(Some(config()));
        worker.offer_auto_transcription(PEER.into(), "theirs".into());
        assert!(started(&events).is_empty());
        assert_eq!(worker.auto_transcriptions.running(), 0);
    }

    /// With Settings off, a chosen chat's new voice messages are still
    /// transcribed, and nobody else's.
    #[test]
    fn a_chosen_chat_is_transcribed_while_settings_is_off() {
        let (mut worker, events, _, _) = worker();
        worker.set_auto_transcription(Some(setup(false)));
        worker.store_message(voice("before", false), None, None);
        assert!(started(&events).is_empty(), "not chosen yet");
        worker.set_chat_auto_transcribe(PEER.into(), true);
        assert!(worker.archive.auto_transcribe(PEER).unwrap());
        assert!(worker.archive.chat(PEER).unwrap().unwrap().auto_transcribe);
        assert!(started(&events).is_empty(), "choosing reaches no backlog");
        worker.store_message(voice("chosen", false), None, None);
        assert_eq!(started(&events), ["chosen"]);
        // Our own, and history, stay out by the same rules.
        worker.store_message(voice("mine", true), None, None);
        worker.syncing = true;
        worker.store_message(voice("history", false), None, None);
        worker.syncing = false;
        assert!(started(&events).is_empty());
        // Let go, the chat is left alone again.
        worker.set_chat_auto_transcribe(PEER.into(), false);
        worker.store_message(voice("after", false), None, None);
        assert!(started(&events).is_empty());
    }

    /// Without a usable provider a chosen chat waits: nothing is sent.
    #[test]
    fn a_chosen_chat_sends_nothing_without_a_provider() {
        let (mut worker, events, _, _) = worker();
        worker.set_chat_auto_transcribe(PEER.into(), true);
        worker.store_message(voice("theirs", false), None, None);
        assert!(started(&events).is_empty());
    }
}
