//! Parlo (fork): automatic transcription of incoming voice messages (#92).
//!
//! Off by default. When Settings > Transcription turns it on, with a provider
//! from Settings > Providers chosen, each worker queues every audio
//! message that arrives live from someone else and runs it through the same
//! path as a manual transcription, a few at a time. While it is off, a chat
//! may still be chosen on its own (its info panel or menu), and then only
//! that chat's voice messages are queued, by the same rules. Nothing from history, from
//! a chat being opened, or sent by us is ever queued, and a message with a
//! transcript already filed is never sent again. Turning it off drops what is
//! still waiting; transcriptions already under way finish.

use std::collections::{HashSet, VecDeque};

use super::TranscriptionConfig;
use crate::model::{Chat, ChatId, Content, Message};
use crate::settings::Settings;

/// Whether automatic transcription can run at all: a provider is chosen and
/// still in Settings > Providers. Its key is checked when a voice message is
/// sent, and a problem shows in that message's bubble.
pub fn usable(settings: &Settings) -> bool {
    TranscriptionConfig::from_settings(settings).is_ok()
}

/// How many automatic transcriptions may run at once on one account, so a
/// burst of voice messages does not hit the provider's rate limit.
pub const CONCURRENCY: usize = 2;

/// How many voice messages may wait at once. Past this the oldest waiting is
/// let go: it can still be transcribed by hand.
pub const MAX_WAITING: usize = 64;

/// Whether a message just filed should be transcribed automatically: a new,
/// live (not history) audio message from someone else.
pub fn wants(message: &Message, is_new: bool, syncing: bool) -> bool {
    is_new && !syncing && !message.from_me && matches!(message.content, Content::Audio { .. })
}

/// What the window hands each worker while automatic transcription can run
/// (a provider is chosen): the provider's
/// configuration, and whether Settings turns it on for every chat. With
/// `every_chat` off, only the chats chosen one by one are transcribed.
#[derive(Clone, Debug, PartialEq)]
pub struct Setup {
    pub config: TranscriptionConfig,
    pub every_chat: bool,
}

/// What one chat's own switch shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChatAuto {
    /// No provider: the switch is off and cannot be turned.
    Unavailable,
    /// Settings already covers every chat: the switch is on and cannot be
    /// turned here.
    EveryChat,
    /// The chat's own choice.
    Chosen(bool),
}

/// Whether `chat` can have a switch of its own: any chat but a channel,
/// whose posts are not voice messages sent to us.
pub fn offered(chat: &Chat) -> bool {
    !chat.is_channel()
}

/// One account's automatic transcriptions: the configuration they use while
/// they can run, the voice messages waiting, and those under way.
#[derive(Debug, Default)]
pub struct Queue {
    config: Option<TranscriptionConfig>,
    every_chat: bool,
    waiting: VecDeque<(ChatId, String)>,
    running: HashSet<(ChatId, String)>,
}

impl Queue {
    /// Applies the window's setup: `Some` while a provider is usable, `None`
    /// to stop. Stopping lets go of every message still waiting; those under
    /// way are left to finish. Turning off `every_chat` keeps the waiting
    /// ones, for the worker to sift with [`Queue::keep_waiting`].
    pub fn configure(&mut self, setup: Option<Setup>) {
        let (config, every_chat) = match setup {
            Some(setup) => (Some(setup.config), setup.every_chat),
            None => (None, false),
        };
        self.config = config;
        self.every_chat = every_chat && self.config.is_some();
        if self.config.is_none() {
            self.waiting.clear();
        }
    }

    /// Whether automatic transcription can run at all, for every chat or for
    /// chosen ones.
    pub fn enabled(&self) -> bool {
        self.config.is_some()
    }

    /// Whether Settings turns it on for every chat.
    pub fn every_chat(&self) -> bool {
        self.every_chat
    }

    /// Lets go of the waiting messages whose chat `keep` refuses, when a chat
    /// stops being chosen or Settings stops covering every chat.
    pub fn keep_waiting(&mut self, mut keep: impl FnMut(&str) -> bool) {
        self.waiting.retain(|(chat, _)| keep(chat));
    }

    /// Queues a voice message, unless automatic transcription cannot run, its
    /// chat is not covered (`chosen` says whether it was chosen on its own),
    /// or it is already waiting or under way. Returns whether it was queued.
    pub fn offer(&mut self, chat: ChatId, message: String, chosen: bool) -> bool {
        if !self.enabled() || !(self.every_chat || chosen) {
            return false;
        }
        let key = (chat, message);
        if self.running.contains(&key) || self.waiting.contains(&key) {
            return false;
        }
        if self.waiting.len() >= MAX_WAITING {
            self.waiting.pop_front();
        }
        self.waiting.push_back(key);
        true
    }

    /// The next voice message to start, when the setting is on and fewer than
    /// [`CONCURRENCY`] are under way. It counts as under way from here until
    /// [`Queue::settled`].
    pub fn start_next(&mut self) -> Option<(ChatId, String, TranscriptionConfig)> {
        let config = self.config.clone()?;
        if self.running.len() >= CONCURRENCY {
            return None;
        }
        let (chat, message) = self.waiting.pop_front()?;
        self.running.insert((chat.clone(), message.clone()));
        Some((chat, message, config))
    }

    /// Marks a transcription finished, by whatever path. Returns whether it
    /// was one of ours, and so freed a place.
    pub fn settled(&mut self, chat: &str, message: &str) -> bool {
        self.running.remove(&(chat.to_owned(), message.to_owned()))
    }

    /// How many are under way.
    pub fn running(&self) -> usize {
        self.running.len()
    }

    /// How many are waiting.
    pub fn waiting(&self) -> usize {
        self.waiting.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Delivery, Media};

    fn config() -> TranscriptionConfig {
        TranscriptionConfig::new(crate::llm_providers::Provider::default(), "")
    }

    fn everyone() -> Setup {
        Setup {
            config: config(),
            every_chat: true,
        }
    }

    fn chosen_only() -> Setup {
        Setup {
            config: config(),
            every_chat: false,
        }
    }

    fn message(from_me: bool, content: Content) -> Message {
        Message {
            id: "voice".into(),
            chat: "chat".into(),
            sender: "sender".into(),
            sender_name: None,
            from_me,
            timestamp: 100,
            history_order: None,
            content,
            status: Delivery::Delivered,
            delivered_at: None,
            read_at: None,
            quoted: None,
            reactions: Vec::new(),
            edited: false,
            mentions: Vec::new(),
            forwarded: false,
            thumbnail: None,
        }
    }

    fn audio() -> Content {
        Content::Audio {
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
        }
    }

    #[test]
    fn only_new_live_incoming_audio_is_wanted() {
        let theirs = message(false, audio());
        assert!(wants(&theirs, true, false));
        // A history replay, or a message we already had, is not new audio.
        assert!(!wants(&theirs, true, true));
        assert!(!wants(&theirs, false, false));
        // Our own voice messages are never sent off automatically.
        assert!(!wants(&message(true, audio()), true, false));
        // Only audio.
        assert!(!wants(
            &message(
                false,
                Content::Text {
                    text: "hi".into(),
                    preview: None,
                }
            ),
            true,
            false
        ));
    }

    #[test]
    fn nothing_is_queued_while_the_setting_is_off() {
        let mut queue = Queue::default();
        assert!(!queue.offer("chat".into(), "a".into(), false));
        assert!(queue.start_next().is_none());
        // Without a usable provider the window hands `None`: off too.
        queue.configure(None);
        assert!(!queue.every_chat());
        assert!(!queue.enabled());
        assert!(!queue.offer("chat".into(), "a".into(), false));
    }

    #[test]
    fn a_burst_runs_a_few_at_a_time_in_arrival_order() {
        let mut queue = Queue::default();
        queue.configure(Some(everyone()));
        for id in ["a", "b", "c", "d"] {
            assert!(queue.offer("chat".into(), id.into(), false));
        }
        let started: Vec<_> = std::iter::from_fn(|| queue.start_next())
            .map(|(_, id, _)| id)
            .collect();
        assert_eq!(started, ["a", "b"]);
        assert_eq!(queue.running(), CONCURRENCY);
        assert_eq!(queue.waiting(), 2);
        assert!(queue.settled("chat", "a"));
        assert_eq!(
            queue.start_next().map(|(_, id, _)| id).as_deref(),
            Some("c")
        );
        assert!(queue.start_next().is_none(), "two are under way again");
        // A manual transcription settling is not one of ours.
        assert!(!queue.settled("chat", "manual"));
    }

    #[test]
    fn a_message_is_queued_once() {
        let mut queue = Queue::default();
        queue.configure(Some(everyone()));
        assert!(queue.offer("chat".into(), "a".into(), false));
        assert!(
            !queue.offer("chat".into(), "a".into(), false),
            "already waiting"
        );
        queue.start_next();
        assert!(
            !queue.offer("chat".into(), "a".into(), false),
            "already under way"
        );
        // The same id in another chat is another message.
        assert!(queue.offer("other".into(), "a".into(), false));
    }

    #[test]
    fn turning_it_off_drops_the_waiting_and_lets_the_running_finish() {
        let mut queue = Queue::default();
        queue.configure(Some(everyone()));
        for id in ["a", "b", "c"] {
            queue.offer("chat".into(), id.into(), false);
        }
        queue.start_next();
        queue.configure(None);
        assert_eq!(queue.waiting(), 0);
        assert_eq!(queue.running(), 1);
        assert!(queue.start_next().is_none());
        assert!(queue.settled("chat", "a"));
        // Turning it back on does not bring the dropped ones back.
        queue.configure(Some(everyone()));
        assert!(queue.start_next().is_none());
    }

    #[test]
    fn a_long_burst_keeps_the_newest() {
        let mut queue = Queue::default();
        queue.configure(Some(everyone()));
        for id in 0..MAX_WAITING + 3 {
            queue.offer("chat".into(), id.to_string(), false);
        }
        assert_eq!(queue.waiting(), MAX_WAITING);
        assert_eq!(
            queue.start_next().map(|(_, id, _)| id).as_deref(),
            Some("3")
        );
    }

    #[test]
    fn with_settings_off_only_chosen_chats_are_queued() {
        let mut queue = Queue::default();
        queue.configure(Some(chosen_only()));
        assert!(queue.enabled());
        assert!(!queue.every_chat());
        assert!(!queue.offer("other".into(), "a".into(), false));
        assert!(queue.offer("chosen".into(), "b".into(), true));
        assert_eq!(
            queue.start_next().map(|(chat, id, _)| (chat, id)),
            Some(("chosen".into(), "b".into()))
        );
        // Settings covering every chat takes in the rest too.
        queue.configure(Some(everyone()));
        assert!(queue.offer("other".into(), "a".into(), false));
    }

    #[test]
    fn a_chat_no_longer_chosen_loses_its_waiting_messages() {
        let mut queue = Queue::default();
        queue.configure(Some(everyone()));
        queue.offer("chosen".into(), "a".into(), true);
        queue.offer("other".into(), "b".into(), false);
        queue.offer("other".into(), "c".into(), false);
        // Settings stops covering every chat; the worker keeps the chosen.
        queue.configure(Some(chosen_only()));
        assert_eq!(queue.waiting(), 3, "configure leaves the sifting");
        queue.keep_waiting(|chat| chat == "chosen");
        assert_eq!(queue.waiting(), 1);
        // Without a usable provider nothing is chosen at all.
        queue.configure(None);
        assert_eq!(queue.waiting(), 0);
        assert!(!queue.offer("chosen".into(), "d".into(), true));
    }
}
