//! What the window knows of an account's translations: each message's
//! band, which chats' stored translations are read, and the text waiting
//! to go out translated, one per chat at most.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::{Answer, Stored, digest};
use crate::app::ComposerMention;
use crate::model::{AccountId, ChatId, ReplyTarget};

/// Bands kept before those of other chats are forgotten.
const BAND_LIMIT: usize = 2000;

/// A chat's stored translations read at once, the newest: half the bands
/// the window keeps, so reading them never forgets them again. An older
/// message's comes from the archive when it is asked for.
pub const LOAD_LIMIT: usize = BAND_LIMIT / 2;

/// Where a translation stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Pending,
    Done(Answer),
    Failed(String),
}

/// A message's translation, as the band under it shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Band {
    pub target: String,
    /// [`digest`] of the text translated: an edit makes the band stale.
    pub source: String,
    pub status: Status,
    /// Chosen in the message's menu: shown even when nothing changed.
    pub asked: bool,
}

/// What the text waiting to go out is.
#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    /// A message, or an edit of the message `editing`.
    Text {
        quoting: Option<ReplyTarget>,
        editing: Option<String>,
    },
    /// The caption of the attachments staged in the chat's composer, with
    /// the message they reply to.
    Caption {
        account: AccountId,
        quoting: Option<ReplyTarget>,
    },
}

/// Text we typed in a chat translated automatically, waiting to go out.
#[derive(Clone, Debug, PartialEq)]
pub struct Outgoing {
    pub chat: ChatId,
    /// Numbers the try, so a late answer to an earlier one is dropped.
    pub serial: u64,
    pub original: String,
    /// The mentions picked in the composer for it.
    pub mentions: Vec<ComposerMention>,
    pub kind: Kind,
    /// The contact's language.
    pub target: String,
    pub status: Status,
}

/// Whether text going out may be sent without a click: only a translation
/// that came back, with the preview turned off. Text already in the
/// contact's language, a failure or a wait always waits for the reader.
pub fn sends_without_approval(status: &Status, preview: bool) -> bool {
    !preview && matches!(status, Status::Done(Answer::Text(_)))
}

/// An account's translations on the window's side. Cheap to clone, which
/// each frame does for the views.
#[derive(Clone, Debug, Default)]
pub struct State {
    bands: Arc<HashMap<(ChatId, String), Band>>,
    /// Chats whose stored translations were asked for, and those that came.
    asked: HashSet<ChatId>,
    loaded: Arc<HashSet<ChatId>>,
    outgoing: HashMap<ChatId, Outgoing>,
    serial: u64,
}

impl State {
    /// The band of a message whose text is still `text`.
    pub fn band(&self, chat: &str, message: &str, text: &str) -> Option<&Band> {
        self.bands
            .get(&(chat.to_owned(), message.to_owned()))
            .filter(|band| band.source == digest(text))
    }

    /// Whether a band is drawn for the message at all.
    pub fn has_band(&self, chat: &str, message: &str) -> bool {
        self.bands
            .contains_key(&(chat.to_owned(), message.to_owned()))
    }

    /// Whether a chat's stored translations are known, so that asking for
    /// one more cannot pay for what the archive has.
    pub fn loaded(&self, chat: &str) -> bool {
        self.loaded.contains(chat)
    }

    /// Notes that a chat's stored translations were asked for; false when
    /// they already were.
    pub fn ask_load(&mut self, chat: &str) -> bool {
        self.asked.insert(chat.to_owned())
    }

    /// A chat's stored translations arrived, the newest first: each
    /// message shows its newest. A band already on screen, the answer to a
    /// request made meanwhile, stays.
    pub fn load(&mut self, chat: ChatId, entries: Vec<Stored>) {
        self.forget_others(&chat);
        let bands = Arc::make_mut(&mut self.bands);
        for entry in entries {
            bands.entry((chat.clone(), entry.message)).or_insert(Band {
                target: entry.target,
                source: entry.source,
                status: Status::Done(entry.answer),
                asked: false,
            });
        }
        self.asked.insert(chat.clone());
        Arc::make_mut(&mut self.loaded).insert(chat);
    }

    /// Keeps the bands bounded: past [`BAND_LIMIT`], only `chat`'s stay,
    /// and the others' are read again from the archive when shown. A chat
    /// past it on its own starts over too.
    fn forget_others(&mut self, chat: &str) {
        if self.bands.len() < BAND_LIMIT {
            return;
        }
        Arc::make_mut(&mut self.bands).retain(|(known, _), _| known == chat);
        self.asked.retain(|known| known == chat);
        Arc::make_mut(&mut self.loaded).retain(|known| known == chat);
        if self.bands.len() >= BAND_LIMIT {
            self.bands = Arc::default();
            self.asked.clear();
            self.loaded = Arc::default();
        }
    }

    /// A translation was asked for; false when the same one is under way.
    /// One asked in the menu is made again over an automatic one, which
    /// may only have been classified.
    pub fn start(
        &mut self,
        chat: ChatId,
        message: String,
        text: &str,
        target: &str,
        asked: bool,
    ) -> bool {
        self.forget_others(&chat);
        let source = digest(text);
        let key = (chat, message);
        if let Some(band) = self.bands.get(&key)
            && band.status == Status::Pending
            && band.source == source
            && super::same_language(&band.target, target)
            && (band.asked || !asked)
        {
            return false;
        }
        Arc::make_mut(&mut self.bands).insert(
            key,
            Band {
                target: target.to_owned(),
                source,
                status: Status::Pending,
                asked,
            },
        );
        true
    }

    /// A message's translation finished or failed. An answer for a target or
    /// a text the band no longer shows is dropped.
    pub fn finish(
        &mut self,
        chat: ChatId,
        message: String,
        target: &str,
        source: &str,
        result: Result<Answer, String>,
    ) {
        if let Some(band) = Arc::make_mut(&mut self.bands).get_mut(&(chat, message))
            && band.source == source
            && super::same_language(&band.target, target)
        {
            band.status = match result {
                Ok(answer) => Status::Done(answer),
                Err(error) => Status::Failed(error),
            };
        }
    }

    /// Hides a message's band for the session: the archive keeps its
    /// translation, which shows again once the chat's are read again.
    pub fn hide(&mut self, chat: ChatId, message: String) {
        Arc::make_mut(&mut self.bands).remove(&(chat, message));
    }

    /// A message's automatic translation was dropped before its request:
    /// its waiting band goes, so it is asked again when the message shows.
    pub fn dropped(&mut self, chat: ChatId, message: String) {
        let key = (chat, message);
        if self
            .bands
            .get(&key)
            .is_some_and(|band| band.status == Status::Pending)
        {
            Arc::make_mut(&mut self.bands).remove(&key);
        }
    }

    /// The chat's text waiting to go out.
    pub fn held(&self, chat: &str) -> Option<&Outgoing> {
        self.outgoing.get(chat)
    }

    /// Holds text going out while it is translated, and returns the try's
    /// serial. `None` while the chat already holds one: it is never
    /// replaced, so nothing typed is lost.
    pub fn hold(&mut self, mut outgoing: Outgoing) -> Option<u64> {
        if self.outgoing.contains_key(&outgoing.chat) {
            return None;
        }
        self.serial += 1;
        outgoing.serial = self.serial;
        outgoing.status = Status::Pending;
        self.outgoing.insert(outgoing.chat.clone(), outgoing);
        Some(self.serial)
    }

    /// The chat's text going out is being translated again; its new serial.
    pub fn retry(&mut self, chat: &str) -> Option<u64> {
        let outgoing = self.outgoing.get_mut(chat)?;
        self.serial += 1;
        outgoing.serial = self.serial;
        outgoing.status = Status::Pending;
        Some(self.serial)
    }

    /// The translation of the chat's text going out, if it is still that
    /// try's.
    pub fn settle(
        &mut self,
        chat: &str,
        serial: u64,
        result: Result<Answer, String>,
    ) -> Option<&Outgoing> {
        let outgoing = self
            .outgoing
            .get_mut(chat)
            .filter(|outgoing| outgoing.serial == serial)?;
        outgoing.status = match result {
            Ok(answer) => Status::Done(answer),
            Err(error) => Status::Failed(error),
        };
        Some(&*outgoing)
    }

    /// Takes the chat's text going out, to send it, edit it or drop it.
    pub fn take(&mut self, chat: &str) -> Option<Outgoing> {
        self.outgoing.remove(chat)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_band_follows_its_request_and_its_text() {
        let mut state = State::default();
        assert!(state.start("c".into(), "m".into(), "olá", "English", false));
        // The same request twice is sent once.
        assert!(!state.start("c".into(), "m".into(), "olá", "English", false));
        // One asked for is made again, without the classifier.
        assert!(state.start("c".into(), "m".into(), "olá", "English", true));
        assert!(!state.start("c".into(), "m".into(), "olá", "English", true));
        assert!(!state.start("c".into(), "m".into(), "olá", "English", false));
        assert_eq!(
            state.band("c", "m", "olá").map(|b| &b.status),
            Some(&Status::Pending)
        );
        assert!(state.band("c", "m", "olá").is_some_and(|b| b.asked));
        state.finish(
            "c".into(),
            "m".into(),
            "english",
            &digest("olá"),
            Ok(Answer::Text("hi".into())),
        );
        assert_eq!(
            state.band("c", "m", "olá").map(|b| &b.status),
            Some(&Status::Done(Answer::Text("hi".into())))
        );
        // An edited message no longer shows the old translation.
        assert!(state.band("c", "m", "olá!").is_none());
        state.hide("c".into(), "m".into());
        assert!(!state.has_band("c", "m"));
    }

    #[test]
    fn a_late_answer_for_another_target_is_dropped() {
        let mut state = State::default();
        state.start("c".into(), "m".into(), "olá", "English", true);
        state.start("c".into(), "m".into(), "olá", "French", true);
        state.finish(
            "c".into(),
            "m".into(),
            "English",
            &digest("olá"),
            Err("late".into()),
        );
        assert_eq!(
            state.band("c", "m", "olá").map(|b| &b.status),
            Some(&Status::Pending)
        );
        state.finish(
            "c".into(),
            "m".into(),
            "French",
            &digest("olá"),
            Err("timeout".into()),
        );
        assert_eq!(
            state.band("c", "m", "olá").map(|b| &b.status),
            Some(&Status::Failed("timeout".into()))
        );
    }

    #[test]
    fn stored_translations_never_replace_a_band_on_screen() {
        let mut state = State::default();
        assert!(state.ask_load("c"));
        assert!(!state.ask_load("c"));
        assert!(!state.loaded("c"));
        state.start("c".into(), "new".into(), "b", "English", true);
        let kept = |message: &str, target: &str, text: &str, answer| Stored {
            message: message.into(),
            target: target.into(),
            source: digest(text),
            answer,
        };
        state.load(
            "c".into(),
            vec![
                // The newest first: it is the one shown.
                kept("old", "French", "a", Answer::Text("Le A".into())),
                kept("old", "English", "a", Answer::Text("A".into())),
                kept("new", "English", "b", Answer::Same),
            ],
        );
        assert!(state.loaded("c"));
        assert_eq!(
            state.band("c", "old", "a").map(|b| &b.status),
            Some(&Status::Done(Answer::Text("Le A".into())))
        );
        assert_eq!(
            state.band("c", "new", "b").map(|b| &b.status),
            Some(&Status::Pending)
        );
    }

    #[test]
    fn a_dropped_request_lets_its_band_be_asked_again() {
        let mut state = State::default();
        state.start("c".into(), "m".into(), "x", "English", false);
        state.dropped("c".into(), "m".into());
        assert!(!state.has_band("c", "m"));
        // A band with an answer stays.
        state.start("c".into(), "m".into(), "x", "English", false);
        state.finish(
            "c".into(),
            "m".into(),
            "English",
            &digest("x"),
            Ok(Answer::Same),
        );
        state.dropped("c".into(), "m".into());
        assert!(state.has_band("c", "m"));
    }

    #[test]
    fn bands_stay_bounded() {
        let mut state = State::default();
        state.load("old".into(), Vec::new());
        for index in 0..BAND_LIMIT {
            state.start("old".into(), index.to_string(), "x", "English", false);
        }
        state.start("new".into(), "m".into(), "x", "English", false);
        assert!(state.has_band("new", "m"));
        assert!(!state.has_band("old", "0"));
        // The other chat's stored translations are read again when shown.
        assert!(!state.loaded("old"));
        assert!(state.ask_load("old"));
        // One chat past the limit on its own starts over.
        for index in 0..BAND_LIMIT {
            state.start("new".into(), index.to_string(), "x", "English", false);
        }
        assert!(state.bands.len() < BAND_LIMIT);
        // Read again after that, its newest stay through the next asks.
        let entries = (0..LOAD_LIMIT)
            .map(|index| Stored {
                message: format!("s{index}"),
                target: "English".into(),
                source: digest("x"),
                answer: Answer::Same,
            })
            .collect();
        state.load("new".into(), entries);
        state.start("new".into(), "next".into(), "x", "English", false);
        assert!(state.loaded("new"));
        assert!(state.has_band("new", "s0"));
    }

    fn typed(chat: &str, text: &str) -> Outgoing {
        Outgoing {
            chat: chat.into(),
            serial: 0,
            original: text.into(),
            mentions: Vec::new(),
            kind: Kind::Text {
                quoting: None,
                editing: Some("edited".into()),
            },
            target: "English".into(),
            status: Status::Pending,
        }
    }

    #[test]
    fn only_the_latest_try_of_text_going_out_settles() {
        let mut state = State::default();
        let first = state.hold(typed("c", "oi")).expect("held");
        let second = state.retry("c").expect("held");
        assert_ne!(first, second);
        assert!(
            state
                .settle("c", first, Ok(Answer::Text("hi".into())))
                .is_none()
        );
        assert_eq!(state.held("c").map(|o| &o.status), Some(&Status::Pending));
        let settled = state
            .settle("c", second, Err("down".into()))
            .expect("current");
        assert_eq!(settled.status, Status::Failed("down".into()));
        assert_eq!(settled.original, "oi");
        assert!(state.retry("other").is_none());
    }

    #[test]
    fn a_chat_holds_one_text_and_never_replaces_it() {
        let mut state = State::default();
        assert!(state.hold(typed("c", "primeiro")).is_some());
        // A second send in the same chat is refused, and the first kept.
        assert_eq!(state.hold(typed("c", "segundo")), None);
        assert_eq!(
            state.held("c").map(|o| o.original.as_str()),
            Some("primeiro")
        );
        // Another chat holds its own.
        assert!(state.hold(typed("d", "outro")).is_some());
        assert_eq!(
            state.take("c").map(|o| o.kind),
            Some(Kind::Text {
                quoting: None,
                editing: Some("edited".into()),
            })
        );
        assert!(state.hold(typed("c", "segundo")).is_some());
    }

    #[test]
    fn nothing_but_a_translation_goes_out_without_a_click() {
        let statuses = [
            Status::Pending,
            Status::Failed("down".into()),
            Status::Done(Answer::Same),
            Status::Done(Answer::Text("hi".into())),
        ];
        for status in &statuses {
            assert!(!sends_without_approval(status, true), "{status:?}");
        }
        for status in &statuses[..3] {
            assert!(!sends_without_approval(status, false), "{status:?}");
        }
        assert!(sends_without_approval(&statuses[3], false));
    }
}
